//! The tree: every feature record in order, read (port of `read` and its helpers in
//! `sw2sc/features.py`).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::bytes::Regex as BRegex;
use regex::Regex;
use serde_json::{json, Value};

use super::planes::{self, data_start, plane_frames, plane_from_ref, plane_inside, plane_refs, sketch_plane, Got};
use super::sketch::{class_tags, dimension_handles, param_value, parameter_records, read_sketch, Tags};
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
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// The inside of KeyWords' `<Feature ... Name="nm" ...>...</Feature>` (lazy, as the Python's
/// `<Feature [^>]*Name="%s"[^>]*>(.*?)</Feature>`).
pub fn kw_feature(kw: &str, nm: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"(?s)<Feature [^>]*Name="{}"[^>]*>(.*?)</Feature>"#, regex::escape(&escape(nm)))).ok()?;
    re.captures(kw).map(|c| c[1].to_string())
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

/// KeyWords' `<Dimension Name="Dn">value</Dimension>` inside `inner`, in order.
pub fn kw_dims(inner: &str) -> Vec<(String, String)> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r#"<Dimension Name="(D\d+)">([^<]*)</Dimension>"#).unwrap());
    re.captures_iter(inner).map(|c| (c[1].to_string(), c[2].to_string())).collect()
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
    Some(v * unit.unwrap_or(1.0))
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
            if (d.value.abs() * 1000.0 - v.abs() * u).abs() <= 0.5 * 10f64.powi(-dec) * u + 1e-9 && v.abs() * u > 10f64.powi(-dec) * u {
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
            let handles: Vec<Handle> = dimension_handles(b, tags, *j, sk.end, &parameters).into_iter().filter(|h| seen.insert(h.clone())).collect();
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
        if e == "Sketch" && ((!rest.contains(r#"Dissectable="true""#) && !rest.contains(r#"Type="Sketch""#)) || ORIGIN_NAMES.contains(&name.as_str())) {
            continue;
        }
        out.push((e.to_string(), name, t_re.captures(rest).map(|t| unescape(&t[1]))));
    }
    out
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

/// Features KeyWords lists that the record numbering missed, found by their name; and boss /
/// cut corrected where KeyWords says which. Returned with the rest, in stream order.
fn recover(b: &[u8], named: Vec<Named>, kw: &str) -> Vec<Named> {
    let listed = kw_features(kw);
    let mut by_name: HashMap<&str, (&str, Option<&str>)> = HashMap::new();
    for (e, n, t) in &listed {
        by_name.insert(n.as_str(), (e.as_str(), t.as_deref())); // (later wins, as a dict)
    }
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
    let named = fixed;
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
            // (the class tag's high bit too, except where the numbering has run past it; a plane
            // found that way is a standard one: see the Python)
            if b[at - 1] & 0x80 != 0 && !taken.contains(&(at - 4)) {
                let mut c = cls.clone().or_else(|| tag_cls.get(&u16_at(b, at - 4)).map(|s| s.to_string()));
                if b[at - 3] & 0x80 == 0 && (c.as_deref() == Some("moRefPlane_c") || t == Some("Plane")) {
                    break;
                }
                if (e == "Extrusion" || e == "Cut") && !matches!(c.as_deref(), Some(BOSS) | Some(CUT) | Some("moCut_c")) {
                    // an extrude is a boss or a cut, whatever a drifted tag says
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
                }
                break;
            }
            i = crate::swfile::find(b, &needle, at + 1);
        }
    }
    let mut all: Vec<Named> = named.into_iter().chain(extra).collect();
    all.sort_by_key(|x| x.1.offset); // stable
    all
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

const RESULT: [&str; 3] = ["moCompEdge_c", "edgeRadiusObject_c", "moCompFace_c"];

/// The edges a fillet rounds: groups of four face references (the two faces that meet there,
/// then the two at its ends). See the Python for how many and how they are told apart.
fn edge_refs(b: &[u8], recs: &[Record], k: Option<usize>, end: usize, fids: &HashSet<u32>, own: u32, s0: usize) -> Vec<[FaceRef; 4]> {
    let mut raw: Vec<RawRef> = Vec::new();
    let mut i = s0;
    while let Some(m) = face_ref_at(b, end, i) {
        let (tag, fd, v, nxt, at) = m;
        if !fids.contains(&fd) {
            i = at + 1;
            continue;
        }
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
    let mut refs: Vec<RawRef> = if n_faces > 0 && raw.len() >= 4 * n_faces {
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
    if refs.is_empty() || refs.len() % 4 != 0 {
        // else the groups each edge is written in (FTC 09's chamfers)
        refs = edge_groups(b, &raw, s0, end);
    }
    if refs.is_empty() || refs.len() % 4 != 0 {
        return vec![];
    }
    // which class tag is the end face: by name where this stream defines the class, else the tag
    // whose references are all 0 or 1
    let tags = class_tags(recs);
    let mut named: HashSet<u16> = refs.iter().filter(|r| tags.get(&(r.0 as u32)).is_some_and(|c| c == "moEndFaceSurfIdRep_c")).map(|r| r.0).collect();
    if named.is_empty() {
        let all: HashSet<u16> = refs.iter().map(|r| r.0).collect();
        let big: HashSet<u16> = refs.iter().filter(|r| r.2 > 1).map(|r| r.0).collect();
        let small: HashSet<u16> = all.difference(&big).copied().collect();
        named = if small.len() == 1 { small } else { refs.iter().filter(|r| r.2 <= 1 && r.3 < 16).map(|r| r.0).collect() };
    }
    let faces: Vec<FaceRef> = refs.iter().map(|r| FaceRef { side: !named.contains(&r.0), fid: r.1, v: r.2 }).collect();
    faces.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect()
}

const GROUP_HEAD: [u8; 8] = [4, 0, 0, 0, 0, 2, 0, 0];

/// A fillet's or chamfer's edges where its own faces aren't numbered 1…N in order: each edge a
/// group headed `04 00 00 00 00 02 00 00`, a u32 and 16 bytes, then its four face references.
/// The first starts within 40 bytes after the 8-byte header, the rest at varying intervals (up to
/// 72 bytes on the NIST parts). A header-shaped run inside a reference is skipped (see the Python).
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

/// An extrude's depth: the value of its first length parameter, or else of its first distance
/// dimension (`ParallelPlaneDistanceDim_c`).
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

/// An extrude's `moEndSpec_c` type: the u32 sixteen bytes into the object. The fixed object
/// prefix and small enum reject drifted records that only carry the estimated class tag.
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
    None
}

fn straight_pattern_path(b: &[u8], start: usize, end: usize, feats: &[Feature]) -> Option<String> {
    let mut found = Vec::new();
    for f in feats {
        let Some(sk) = &f.sketch else { continue };
        if f.kind != "sketch" || sk.used || sk.lines.len() != 1 || !sk.arcs.is_empty() || !sk.circles.is_empty() || f.fid == 0 {
            continue;
        }
        let (a, c) = sk.lines[0];
        let (Some(&p), Some(&q)) = (sk.points.get(&a), sk.points.get(&c)) else { continue };
        if (q.0 - p.0).hypot(q.1 - p.1) < 1e-12 {
            continue;
        }
        if b[start..end].windows(4).any(|w| w == f.fid.to_le_bytes()) {
            found.push(f.name.clone());
        }
    }
    (found.len() == 1).then(|| found.remove(0))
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

fn num_or_null(x: Option<f64>) -> Value {
    x.map_or(Value::Null, |v| json!(v))
}

fn is_fillet_class(cls: &str, saved_type: Option<&str>) -> bool {
    cls == FILLET || (cls == "edgeRadiusObject_c" && saved_type == Some("Fillet"))
}

/// The part's features in order, or None when the stream can't be numbered.
pub fn read(sw: &SwFile) -> Option<Vec<Feature>> {
    let b: &[u8] = sw.streams.get(STREAM)?;
    if b.is_empty() {
        return None;
    }
    let mut start = archive::start_number(b);
    let old_file = start.is_none();
    let mut outside: Option<HashSet<i64>> = None;
    if start.is_none() {
        // files saved before 2015 carry on Contents/Config-0's numbering
        if let Some(main) = sw.streams.get(&STREAM.replace("-ResolvedFeatures", "")) {
            outside = Some(archive::class_numbers(&archive::records(main, Some(0), None, false)).values().copied().collect());
        }
        start = Some(archive::old_start_number(b, outside.as_ref())?);
    }
    let recs = archive::records(b, start, outside.as_ref(), true);
    let kw = sw.xml("swXmlContents/KeyWords").unwrap_or_default();
    let kw_feature_types: HashMap<String, String> = kw_features(&kw).into_iter().filter_map(|(_e, name, kind)| kind.map(|k| (name, k))).collect();
    // each sketch's current dimensions by name, from KeyWords (a stale record isn't listed)
    let sk_re = Regex::new(r#"(?s)<Sketch id="\d+" Name="([^"]*)"[^>/]*>(.*?)</Sketch>"#).unwrap();
    let mut kw_sk_dims: HashMap<String, HashSet<String>> = HashMap::new();
    let mut kw_sk_shown: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for c in sk_re.captures_iter(&kw) {
        let name = unescape(&c[1]);
        let shown: Vec<(String, String)> = kw_dims(&c[2]).into_iter().map(|(n, v)| (n, unescape(&v))).collect();
        kw_sk_dims.insert(name.clone(), shown.iter().map(|(n, _)| n.clone()).collect());
        kw_sk_shown.insert(name, shown);
    }
    let kw_sketches: HashSet<String> = Regex::new(r#"<Sketch id="\d+" Name="([^"]*)""#).unwrap().captures_iter(&kw).map(|c| unescape(&c[1])).collect();
    let tags: Tags = class_tags(&recs);
    let (by_id, by_off) = plane_frames(b, &recs);
    let mut named: Vec<Named> = Vec::new();
    let mut origin_seen = false;
    for (k, r) in recs.iter().enumerate() {
        if r.cls == "moOriginProfileFeature_c" {
            origin_seen = true;
        }
        if !is_feature_class(&r.cls) || (r.cls == "moRefPlane_c" && !origin_seen) {
            continue;
        }
        if let Some(nm) = planes::name(b, r) {
            named.push((Some(k), r.clone(), nm));
        }
    }
    let named = recover(b, named, &kw);
    // seeded from the whole file where its numbering drifted before the first sketch
    let mut learned: Tags = super::sketch::handle_tags_file(b, &tags, &recs);
    // the unit KeyWords shows lengths in (as mm), once a value has shown it
    let mut unit: Option<f64> = None;
    let mut local: Option<std::collections::HashMap<String, Vec<u8>>> = None;
    let mut out: Vec<Feature> = Vec::new();
    let mut last_sketch: Option<usize> = None; // index into out
    let fids: HashSet<u32> = named.iter().map(|x| fid(b, &x.1)).collect();
    let rec_offsets: Vec<usize> = recs.iter().map(|x| x.offset).collect();
    for n in 0..named.len() {
        let (k0, ref r, ref nm) = named[n];
        let end = if n + 1 < named.len() { named[n + 1].1.offset } else { b.len() };
        let mut k = k0;
        if k.is_none() && r.cls != FILLET && r.cls != CHAMFER {
            // found by name: the records nearby stand in for it
            k = Some(rec_offsets.partition_point(|&o| o <= r.offset).saturating_sub(1));
        }
        let cls = r.cls.as_str();
        // a Hole Wizard's 3D placement sketch found by name (KeyWords lists it as a sketch)
        let hole_3d = cls == SKETCH && k0.is_none() && nm.starts_with("3D") && out.last().is_some_and(|x| x.cls == HOLE);
        let last_name = last_sketch.map(|i| out[i].name.clone());
        let mut f: Feature;
        if cls == SKETCH && !hole_3d {
            let k = k.unwrap();
            let mut sk = Sketch::new(nm, r.offset);
            sk.end = end;
            sk.diameter_names = kw_sk_shown.get(nm).cloned().unwrap_or_default().iter().filter(|(_, text)| text.to_uppercase().contains("MOD-DIAM")).map(|(name, _)| name.clone()).collect();
            read_sketch(b, &tags, &mut sk, r.offset, end, Some(&mut learned), old_file);
            if kw_sketches.contains(nm) {
                let keep = kw_sk_dims.get(nm).cloned().unwrap_or_default();
                sk.dims.retain(|d| keep.contains(&d.name));
            }
            recover_radius_dimensions(b, &tags, &mut sk, &kw, &kw_sk_shown.get(nm).cloned().unwrap_or_default());
            let (pl, how) = sketch_plane(b, &recs, k, &by_id, &by_off);
            if pl.is_some() {
                add_got(&mut sk, pl, &how, false);
            } else {
                let prev = if n > 0 { named[n - 1].1.offset } else { 0 };
                let refs = plane_refs(b, &recs, prev, r.offset);
                if let Some(&(o, nc)) = refs.last() {
                    let (pl, how) = plane_from_ref(b, &recs, o, nc, &by_id, &by_off);
                    if pl.is_some() {
                        add_got(&mut sk, pl, &format!("plane reference before it: {how}"), false);
                        // some files write a sketch's plane reference after it, among its own
                        // records (the one before is then another's): tried too
                        let (pl2, how2) = plane_inside(b, &recs, r.offset, end, &by_id, &by_off);
                        add_got(&mut sk, pl2, &format!("plane reference after it: {how2}"), false);
                    }
                }
            }
            if sk.planes.is_empty() {
                let (pl, how) = plane_inside(b, &recs, r.offset, end, &by_id, &by_off);
                add_got(&mut sk, pl, &how, false);
            }
            if unit.is_none() {
                unit = sketch_unit(&kw, &sk);
            }
            f = Feature::new("sketch", nm, r.offset, cls);
            f.sketch = Some(sk);
        } else if cls == "moBossThin_c" || cls == "moCutThin_c" || cls == "moExtruThin_c" {
            // a thin extrude: KeyWords' D1 its depth, D5 its wall's thickness
            f = Feature::new(if cls == "moCutThin_c" { "cut" } else { "boss" }, nm, r.offset, cls);
            f.profile = last_name;
            let dims: HashMap<String, String> = kw_element(&kw, nm).map(|i| kw_dims(&i).into_iter().collect()).unwrap_or_default();
            f.depth_mm = kw_length(dims.get("D1").map(|s| s.as_str()), b, r.offset, end, &mut unit);
            f.thin_mm = kw_length(dims.get("D5").map(|s| s.as_str()), b, r.offset, end, &mut unit);
            if f.depth_mm.is_none_or(|v| v == 0.0) || f.thin_mm.is_none_or(|v| v == 0.0) {
                f.kind = "tbd".into();
                f.reason = "thin extrude's depth or thickness not read".into();
            }
        } else if cls == BOSS || cls == CUT || cls == "moCut_c" {
            f = Feature::new(if cls == BOSS { "boss" } else { "cut" }, nm, r.offset, cls);
            f.profile = last_name;
            f.end_type = end_type(b, &recs, k.unwrap(), end).map(|t| t as i32);
            f.mid_plane = f.end_type == Some(6);
            // where the numbering drifts, a boss can read as a cut: a default name that says the
            // other kind is tried too
            if f.kind == "cut" && (nm.starts_with("Boss") || nm.starts_with("Бобышка")) {
                f.alt_kind = Some("boss".into());
            } else if f.kind == "boss" && (nm.starts_with("Cut") || nm.starts_with("Вырез") || nm.starts_with("Enl")) {
                f.alt_kind = Some("cut".into());
            }
            let mut dep = depth(b, &recs, k.unwrap(), end);
            if dep.is_none() {
                // no distance in its records: KeyWords' D1 for it (a blind depth; through all has none)
                let re = Regex::new(&format!(r#"(?s)<Extrusion [^>]*Name="{}"[^>/]*>(.*?)</Extrusion>"#, regex::escape(&escape(nm)))).unwrap();
                let d1 = re.captures(&kw).and_then(|c| kw_dims(&c[1]).into_iter().find(|d| d.0 == "D1")).map(|d| d.1);
                dep = d1.and_then(|t| kw_length(Some(&t), b, r.offset, end, &mut unit)).filter(|&mm| mm != 0.0).map(|mm| mm / 1000.0);
            }
            match dep {
                None => f.through_all = true,
                Some(d) => f.depth_mm = Some(d * 1000.0),
            }
            if f.end_type == Some(9) {
                f.through_all = true;
                f.mid_plane = true;
                f.depth_mm = None;
            }
            // a thin extrude kept under the plain class (older files): KeyWords gives its wall as D5
            let re = Regex::new(&format!(r#"(?s)<Extrusion ([^>]*Name="{}"[^>/]*)>(.*?)</Extrusion>"#, regex::escape(&escape(nm)))).unwrap();
            if let Some(c) = re.captures(&kw) {
                if let Some(d5) = kw_dims(&c[2]).into_iter().find(|d| d.0 == "D5") {
                    if nm.contains("Thin") || c[1].contains("Thin") {
                        f.thin_mm = kw_length(Some(&d5.1), b, r.offset, end, &mut unit);
                    }
                }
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
        } else if cls == CHAMFER || is_fillet_class(cls, kw_feature_types.get(nm).map(String::as_str)) {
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
            let d2n = [0xff, 0xfe, 0xff, 0x02, b'D', 0, b'2', 0];
            if rad.is_none() {
                rad = find_in(b, &d1, r.offset, end).and_then(|j| param_value(b, j));
            }
            let groups = edge_refs(b, &recs, k, end, &fids, fid(b, r), r.offset);
            f.edges = groups.iter().map(|g| (g[0], g[1])).collect();
            f.edge_ends = groups.iter().map(|g| (g[2], g[3])).collect();
            if f.kind == "chamfer" {
                rad = find_in(b, &d1, r.offset, end).and_then(|j| param_value(b, j));
                let j2 = find_in(b, &d2n, r.offset, end);
                let d2 = j2.and_then(|j| param_value(b, j));
                let owner = j2.and_then(|j| recs.iter().filter(|x| x.offset <= j).next_back());
                match d2 {
                    Some(d2) if owner.is_some_and(|o| o.cls == "moAngleParameter_c") || (0.1 < d2 && d2 < std::f64::consts::PI) => {
                        f.chamfer_deg = Some(py_round(d2.to_degrees(), 6));
                    }
                    Some(d2) if 1e-7 < d2 && d2 < 10.0 => f.chamfer_mm2 = Some(d2 * 1000.0),
                    _ => f.chamfer_deg = Some(45.0),
                }
            }
            match rad {
                Some(v) if v != 0.0 && 1e-7 < v && v < 10.0 && !f.edges.is_empty() => f.radius_mm = Some(v * 1000.0),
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
            if !f.hole.contains_key("diameter") {
                if let Some(d) = hole_from_name(nm) {
                    f.hole.insert("diameter".into(), json!(d));
                }
            }
            if !f.hole.contains_key("diameter") {
                f.kind = "tbd".into();
                f.reason = "hole's size not read".into();
            }
        } else if cls == "moShell_c" {
            // a shell: KeyWords' D1 its thickness; the face it opens named like a mirror's
            f = Feature::new("shell", nm, r.offset, cls);
            let d1 = kw_feature(&kw, nm).and_then(|i| kw_dims(&i).into_iter().find(|d| d.0 == "D1")).map(|d| d.1);
            f.thin_mm = d1.and_then(|t| kw_length(Some(&t), b, r.offset, end, &mut unit));
            f.mirror_face = first_face(b, r.offset, end, &fids, fid(b, r));
            if f.thin_mm.is_none_or(|v| v == 0.0) {
                f.kind = "tbd".into();
                f.reason = "shell's thickness not read".into();
            }
        } else if ["moCosmeticThread_c", "moRefAxis_c", "moRefPoint_c", "moSensor_c", "moHelix_c", "moRefCurve_c", "moSketchBitmap_c", "moExtObject_c", "moDatumTarget_c", "moCoordSys_c"].contains(&cls) {
            f = Feature::new("absorbed", nm, r.offset, cls);
            f.reason = format!("{cls}: reference geometry or annotation, no solid; not converted yet");
        } else if cls == "moCombineBodies_c" {
            f = Feature::new("absorbed", nm, r.offset, cls);
            f.reason = "combine of bodies: the converter joins bodies as it goes".into();
        } else if cls == "moSweep_c" || cls == "moSweepCut_c" {
            // a sweep: a profile and a path, the two sketches before it (the profile the one
            // with a closed loop; the search tries them the other way round too)
            f = Feature::new(if cls == "moSweep_c" { "sweep" } else { "sweepcut" }, nm, r.offset, cls);
            let two: Vec<usize> = out.iter().enumerate().filter(|(_, x)| x.kind == "sketch").map(|(i, _)| i).collect();
            if two.len() >= 2 {
                let (a, c) = (two[two.len() - 2], two[two.len() - 1]);
                let closed = |i: usize| !crate::design::profile_loops(out[i].sketch.as_ref().unwrap()).is_empty();
                let (prof, path) = if closed(a) && !closed(c) { (a, c) } else { (c, a) };
                f.profile = Some(out[prof].name.clone());
                f.path = Some(out[path].name.clone());
                out[prof].sketch.as_mut().unwrap().used = true;
                out[path].sketch.as_mut().unwrap().used = true;
            } else {
                f.kind = "tbd".into();
                f.reason = "sweep's profile and path not found".into();
            }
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
        } else if cls == "moRib_c" {
            // its wall is read from its own faces in the part's solid, after the tree (ribs)
            f = Feature::new("rib", nm, r.offset, cls);
        } else if cls == "moDraft_c" || cls == "moMoveFace_c" {
            // a draft: KeyWords' D1 its angle; a move face (offset): D1 its distance. Which faces,
            // and a draft's neutral plane and pull, are found from the part's own solid (search)
            let draft = cls == "moDraft_c";
            f = Feature::new(if draft { "draft" } else { "moveface" }, nm, r.offset, cls);
            let dims: Vec<(String, String)> = kw_feature(&kw, nm).map(|i| kw_dims(&i)).unwrap_or_default();
            let d1 = dims.iter().find(|d| d.0 == "D1").map(|d| d.1.clone());
            if draft {
                f.draft_deg = d1.as_deref().and_then(|t| kw_angle(t, b, r.offset, end)).filter(|&v| v != 0.0);
            } else if dims.len() == 1 {
                // an offset; a translate or rotate names more
                f.move_mm = d1.as_deref().and_then(|t| kw_length(Some(t), b, r.offset, end, &mut unit)).filter(|&v| v != 0.0);
            }
            if (if draft { f.draft_deg } else { f.move_mm }).is_none() {
                f.kind = "tbd".into();
                f.reason = format!("{} not read", if draft { "draft's angle" } else { "move face's distance" });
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
            let dims: Vec<(String, String)> = kw_feature(&kw, nm).map(|i| kw_pattern_dims(&i)).unwrap_or_default();
            let mut dmap: HashMap<String, String> = dims.iter().cloned().collect();
            if kind == "linear" {
                if let Some((count, spacing)) = fixed_pattern_dims(&dims) {
                    dmap.entry("D1".into()).or_insert(count);
                    dmap.entry("D3".into()).or_insert(spacing);
                }
            }
            let val = |k: &str| dmap.get(k).and_then(|v| first_number(&unescape(v), true));
            let angle = dims.iter().find(|(_, v)| unescape(v).contains('°')).and_then(|(k, _)| val(k));
            f.pattern.insert("kind".into(), json!(kind));
            f.pattern.insert("count1".into(), num_or_null(val("D1")));
            if kind == "circular" {
                f.pattern.insert("angle".into(), num_or_null(angle));
            } else {
                let s1 = kw_length(dmap.get("D3").map(|s| s.as_str()), b, r.offset, end, &mut unit);
                f.pattern.insert("spacing1".into(), num_or_null(s1));
                f.pattern.insert("count2".into(), num_or_null(val("D2")));
                let s2 = kw_length(dmap.get("D4").map(|s| s.as_str()), b, r.offset, end, &mut unit);
                f.pattern.insert("spacing2".into(), num_or_null(s2));
            }
            if kind == "curve" {
                f.path = straight_pattern_path(b, r.offset, end, &out);
                f.pattern.insert("kind".into(), json!("linear"));
            }
            let zero = |x: Option<f64>| x.is_none_or(|v| v == 0.0);
            if kind == "curve" && (zero(val("D1")) || zero(val("D3")) || f.path.is_none()) {
                f.kind = "tbd".into();
                f.reason = "curve pattern's straight path, count or spacing not read".into();
            } else if zero(val("D1")) || (kind == "circular" && zero(angle)) || (kind == "linear" && zero(val("D3"))) {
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
            let sk_ok = last_sketch.and_then(|li| out[li].sketch.as_ref().map(|s| !s.used && !s.lines.is_empty()).filter(|x| *x).map(|_| li));
            if f.mirror_planes.is_empty() {
                if let Some(li) = sk_ok {
                    f.profile = Some(out[li].name.clone());
                } else {
                    f.kind = "tbd".into();
                    f.reason = "split's tool (plane or sketch) not read".into();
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
            // a cut with a surface: the surface survives in the saved solid as the cut's own
            // faces (tagged kind 53 with this feature's id) — imported as sheets and used as the
            // splits' tools in the design. The boundary surface it came from is absorbed; the
            // rebuild chooses which pieces are kept.
            f = Feature::new("surfcut", nm, r.offset, cls);
            f.fid = fid(b, r);
            let imp_nm = out.iter().rev().find(|x| x.cls == "moNetBlend_c").map(|x| x.name.clone()).unwrap_or_else(|| format!("{nm} surface"));
            f.sheets = cut_sheet(sw, f.fid, &imp_nm);
            if f.sheets.is_empty() {
                f.kind = "tbd".into();
                f.reason = "the cutting surface's faces not found in the solid".into();
            }
        } else if cls == "moDeleteBody_c" {
            // a body delete: which body is chosen in the rebuild (its data record's id isn't
            // resolved to a body yet)
            f = Feature::new("deletebody", nm, r.offset, cls);
        } else if (cls == "mo3DProfileFeature_c" && out.last().is_some_and(|x| x.cls == HOLE)) || hole_3d {
            // a Hole Wizard hole's 3D placement sketch: its points become a sketch of points on a
            // plane through them
            let pts = points_3d(b, r.offset, end);
            match if pts.is_empty() { None } else { placement_from_3d(nm, r.offset, &pts) } {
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
        if cls != SKETCH {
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
        f.fid = fid(b, r);
        let is_sketch = f.kind == "sketch";
        out.push(f);
        if is_sketch {
            last_sketch = Some(out.len() - 1);
        }
    }
    correct_repeated_sketches(sw, &mut out);
    shared_sketches(&mut out);
    // the first sketch with no plane reference at all: the three standard planes, for the
    // rebuild check to choose between (see the Python)
    if let Some(first) = out.iter_mut().find(|f| f.kind == "sketch") {
        let sk = first.sketch.as_mut().unwrap();
        if sk.planes.is_empty() && !(sk.lines.is_empty() && sk.arcs.is_empty() && sk.circles.is_empty()) {
            for fr in STANDARD_PLANES {
                sk.add_plane(&(fr, [0.0, 0.0, 0.0]), "no plane reference: a standard plane tried", false);
            }
        }
    }
    absorb_surface_inputs(&mut out);
    let mut out = place_holes(out);
    edge_lines(sw, &mut out);
    hole_planes(sw, &mut out);
    hole_point_axes(sw, &mut out);
    final_planes(sw, &mut out);
    ribs(sw, &mut out);
    Some(out)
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
    (start..stop).map(|k| f64s::<3>(b, k)).find(|v| v.iter().all(|x| 1e-3 < *x && *x < 1e3))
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
        let Some(key) = hole_param(&name) else { continue };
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
/// A 3D sketch's points (metres) from their own records: 1.0 (from 2018 then 8 zero bytes), a
/// 2-byte tag, x y z, the entity's kind (01 first point, 08 further points); see the Python.
fn point_records_3d(b: &[u8], s: usize, e: usize) -> Vec<[f64; 3]> {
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
            if k + 27 > b.len() || !matches!(b[k + 24], 1 | 8) || b[k + 25] != 0 {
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

/// A 3D sketch's points (metres): from their records where found; else the coordinate triples
/// its records write at least twice, in the order first written (see the Python).
fn points_3d(b: &[u8], s: usize, e: usize) -> Vec<[f64; 3]> {
    let recs = point_records_3d(b, s, e);
    if !recs.is_empty() {
        return recs;
    }
    let mut count: HashMap<&[u8], usize> = HashMap::new();
    let mut order: Vec<[f64; 3]> = Vec::new();
    let e = e.min(b.len());
    for j in s..e.saturating_sub(24).max(s) {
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
    let o = pts[0];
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

fn hole_from_name(name: &str) -> Option<f64> {
    static C: OnceLock<Regex> = OnceLock::new();
    static T: OnceLock<Regex> = OnceLock::new();
    let clearance = C.get_or_init(|| Regex::new(r"^M(\d+(?:\.\d+)?)(?:x(\d+(?:\.\d+)?))?\s+Clearance Hole").unwrap());
    let tapped = T.get_or_init(|| Regex::new(r"^(?:Tap Drill for )?M(\d+(?:\.\d+)?)(?:x(\d+(?:\.\d+)?))?\s+(?:Tapped Hole|Tap)").unwrap());
    let row = |d: f64| ISO_METRIC.iter().find(|r| r.0 == d).copied();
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

/// A KeyWords angle in degrees ("12.5°"), exact where the record (`b[lo..hi]`) keeps a double
/// in radians that rounds to it (see the Python `_kw_angle`).
fn kw_angle(text: &str, b: &[u8], lo: usize, hi: usize) -> Option<f64> {
    let (v, dec) = shown_number(text)?;
    let half = 0.5 * 10f64.powi(-dec) + 1e-9;
    let mut i = lo;
    while i + 8 < hi && i + 8 <= b.len() {
        let d = f64_at(b, i);
        if d == d && 1e-6 < d && d < std::f64::consts::PI && (d.to_degrees() - v).abs() <= half {
            return Some(d.to_degrees());
        }
        i += 1;
    }
    Some(v)
}

/// A draft's or move face's faces are found by where they end up: the part's own flat faces
/// (see the Python `_final_planes`).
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
    let base: HashMap<String, Sketch> = out
        .iter()
        .filter_map(|f| f.sketch.as_ref().filter(|s| !s.points.is_empty()).map(|s| (f.name.clone(), s.clone())))
        .collect();
    let mut moves: Vec<(String, usize, String, usize)> = Vec::new();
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

fn place_holes(mut out: Vec<Feature>) -> Vec<Feature> {
    let holes: Vec<(String, usize)> = out.iter().filter(|x| x.kind == "hole").map(|x| (x.name.clone(), x.offset)).collect();
    for (name, off) in holes {
        let i = out.iter().position(|x| x.name == name && x.offset == off).unwrap();
        let after: Vec<usize> = (i + 1..(i + 3).min(out.len())).collect();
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
    for f in out.iter_mut() {
        if f.kind != "sketch" {
            continue;
        }
        let sk = f.sketch.as_mut().unwrap();
        for (fr, how) in sk.planes.clone() {
            if how.contains("rotation") {
                sk.add_plane(&(transpose(&fr.0), fr.1), &format!("{how} (transposed)"), false);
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
    for f in out.iter_mut() {
        if ["boss", "cut", "revolve", "revcut"].contains(&f.kind.as_str()) && !f.profile.as_ref().is_some_and(|p| sketches.contains(p)) {
            f.kind = "tbd".into();
            f.reason = "the sketch it uses wasn't found".into();
        }
    }
    // one whose sketch has no curves read (an older layout) has nothing to build from
    let empty: HashSet<String> = out
        .iter()
        .filter(|f| f.kind == "sketch" && f.sketch.as_ref().is_some_and(|s| s.lines.is_empty() && s.arcs.is_empty() && s.circles.is_empty()))
        .map(|f| f.name.clone())
        .collect();
    for k in 0..out.len() {
        let solid_before = out[..k].iter().any(|x| ["boss", "cut", "revolve", "revcut", "sweep", "import"].contains(&x.kind.as_str()));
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
        }
    }
    let used: HashSet<String> = out.iter().filter_map(|f| f.profile.clone()).collect();
    for f in out.iter_mut() {
        if f.kind == "sketch" && !used.contains(&f.name) && f.sketch.as_ref().unwrap().planes.is_empty() {
            let s = f.sketch.as_mut().unwrap();
            if s.points.is_empty() && s.lines.is_empty() && s.arcs.is_empty() && s.circles.is_empty() {
                // an empty sketch (SolidWorks keeps them): written empty, on the Front plane, so
                // the tree keeps its names and order (see the Python)
                s.add_plane(&(FRONT, [0.0, 0.0, 0.0]), "an empty sketch whose plane isn't read: kept for its place in the tree", false);
            } else {
                f.kind = "absorbed".into();
                f.reason = "sketch plane not read (no feature uses this sketch)".into();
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
fn face_points(part: &crate::parasolid::Partition, face: i64) -> Vec<[f64; 3]> {    let mut out = Vec::new();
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

/// Each rib's wall from its own faces in the part's solid (as `_ribs`). Ported from cadkit-kernel
/// crates/ck-swedit/src/rib.rs (`rebuild`), MIT OR Apache-2.0.
fn ribs(sw: &SwFile, feats: &mut [Feature]) {
    if !feats.iter().any(|f| f.kind == "rib") {
        return;
    }
    let part = crate::step::parasolid_sources(sw).first().and_then(|(_n, d)| crate::parasolid::read(d).ok());
    let tagged = part.as_ref().map(tagged_faces).unwrap_or_default();
    for f in feats.iter_mut().filter(|f| f.kind == "rib") {
        let mut faces: Vec<(String, [f64; 3], [f64; 3], Vec<[f64; 3]>)> = Vec::new();
        if let Some(part) = part.as_ref() {
            for ((_k, fid, _l), v) in &tagged {
                if *fid != f.fid as i64 {
                    continue;
                }
                for (s, face) in v {
                    if let Some(n) = part.get(*s) {
                        let (p, nn) = if n.name == "PLANE" { (n.v("pvec"), n.v("normal")) } else { ([0.0; 3], [0.0; 3]) };
                        faces.push((n.name.clone(), p, nn, face_points(part, *face)));
                    }
                }
            }
        }
        if let Err(why) = rib_from_faces(f, &faces) {
            f.kind = "tbd".into();
            f.reason = format!("rib: {why}");
        }
    }
}

/// Fills `f.rib` and `f.thin_mm` from the rib's faces (surface type, point, normal, vertices; m),
/// as `_rib_from_faces`. Ported from cadkit-kernel crates/ck-swedit/src/rib.rs, MIT OR Apache-2.0.
fn rib_from_faces(f: &mut Feature, faces: &[(String, [f64; 3], [f64; 3], Vec<[f64; 3]>)]) -> Result<(), &'static str> {
    type V = [f64; 3];
    let dot = |a: V, c: V| a[0] * c[0] + a[1] * c[1] + a[2] * c[2];
    let sub = |a: V, c: V| [a[0] - c[0], a[1] - c[1], a[2] - c[2]];
    let mm = |a: V| [a[0] * 1000.0, a[1] * 1000.0, a[2] * 1000.0];
    if faces.is_empty() {
        return Err("its faces aren't in the part's solid");
    }
    if faces.iter().any(|x| x.0 != "PLANE") {
        return Err("a curved face");
    }
    let planes: Vec<(V, V, Vec<V>)> = faces.iter().map(|(_n, p, n, q)| (mm(*p), *n, q.iter().map(|x| mm(*x)).collect())).collect();
    let mut best: Option<(f64, usize, usize)> = None;
    for i in 0..planes.len() {
        for j in i + 1..planes.len() {
            let ((pi, ni, qi), (pj, nj, qj)) = (&planes[i], &planes[j]);
            if (dot(*ni, *nj).abs() - 1.0).abs() > 1e-7 || dot(*ni, sub(*pj, *pi)).abs() < 1e-3 {
                continue;
            }
            let pts: Vec<V> = qi.iter().chain(qj.iter()).cloned().collect();
            if pts.is_empty() {
                continue;
            }
            let lo: V = [0, 1, 2].map(|k| pts.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min));
            let hi: V = [0, 1, 2].map(|k| pts.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max));
            let d = sub(hi, lo);
            let ext = dot(d, d).sqrt();
            if best.map_or(true, |b| ext > b.0) {
                best = Some((ext, i, j));
            }
        }
    }
    let Some((_e, i, j)) = best else { return Err("no two parallel side faces") };
    let (nc, pi, pj) = (planes[i].1, planes[i].0, planes[j].0);
    let t = dot(nc, sub(pj, pi)).abs();
    let o: V = [0, 1, 2].map(|k| (pi[k] + pj[k]) / 2.0);
    let axes: [V; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    // the world axis least along the normal (the first of equals, as Python's min)
    let mut ax = axes[0];
    for a in &axes[1..] {
        if dot(*a, nc).abs() < dot(ax, nc).abs() {
            ax = *a;
        }
    }
    let x0 = sub(ax, [dot(ax, nc) * nc[0], dot(ax, nc) * nc[1], dot(ax, nc) * nc[2]]);
    let lx = dot(x0, x0).sqrt();
    let x = [x0[0] / lx, x0[1] / lx, x0[2] / lx];
    let y = [nc[1] * x[2] - nc[2] * x[1], nc[2] * x[0] - nc[0] * x[2], nc[0] * x[1] - nc[1] * x[0]];
    let xy = |p: V| (dot(sub(p, o), x), dot(sub(p, o), y));
    let mut segs: Vec<([f64; 2], [f64; 2])> = Vec::new();
    for k in 0..planes.len() {
        if k == i || k == j {
            continue;
        }
        let (_p, nk, pts) = &planes[k];
        if dot(*nk, nc).abs() > 1e-7 {
            return Err("a face neither a side nor on the free edge");
        }
        if pts.is_empty() {
            return Err("a free-edge face without vertices");
        }
        let n2 = (dot(*nk, x), dot(*nk, y));
        let ln = n2.0.hypot(n2.1);
        let d = (-n2.1 / ln, n2.0 / ln);
        let q: Vec<(f64, f64)> = pts.iter().map(|p| xy(*p)).collect();
        let q0 = q[0];
        let tt: Vec<f64> = q.iter().map(|(a, c)| (a - q0.0) * d.0 + (c - q0.1) * d.1).collect();
        let lo = tt.iter().cloned().fold(f64::INFINITY, f64::min);
        let hi = tt.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        segs.push(([q0.0 + lo * d.0, q0.1 + lo * d.1], [q0.0 + hi * d.0, q0.1 + hi * d.1]));
    }
    if segs.is_empty() {
        return Err("no free-edge face");
    }
    let dist = |a: [f64; 2], c: [f64; 2]| (a[0] - c[0]).hypot(a[1] - c[1]);
    let scale = segs.iter().map(|s| dist(s.0, s.1)).fold(0.0, f64::max);
    let near = |a: [f64; 2], c: [f64; 2]| dist(a, c) < 1e-4 * (1.0 + scale);
    let mut chain = vec![segs.remove(0)];
    while !segs.is_empty() {
        let (head, tail) = (chain[0].0, chain[chain.len() - 1].1);
        let Some(k) = (0..segs.len()).find(|&k| near(segs[k].0, tail) || near(segs[k].1, tail) || near(segs[k].0, head) || near(segs[k].1, head)) else {
            return Err("its free-edge faces don't form one chain");
        };
        let s = segs.remove(k);
        if near(s.0, tail) {
            chain.push(s);
        } else if near(s.1, tail) {
            chain.push((s.1, s.0));
        } else if near(s.1, head) {
            chain.insert(0, s);
        } else {
            chain.insert(0, (s.1, s.0));
        }
    }
    f.thin_mm = Some(t);
    let mut pts = vec![chain[0].0];
    pts.extend(chain.iter().map(|s| s.1));
    f.rib = Some((o, x, y, pts));
    Ok(())
}

/// A body move's (rotation, translation m), as `_body_move`: the first rotation in its records,
/// then 8 bytes, then three doubles.
fn body_move(b: &[u8], s: usize, e: usize) -> Option<([f64; 9], [f64; 3])> {
    let i = super::planes::triads(b, s, e).next()?;
    if i + 72 + 8 + 24 > b.len() {
        return None;
    }
    let t: [f64; 3] = f64s(b, i + 80);
    t.iter().all(|x| x.abs() < 100.0).then(|| (f64s::<9>(b, i), t))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let raw = 42u32.to_le_bytes();
        assert_eq!(straight_pattern_path(&raw, 0, raw.len(), &[feature]), Some("Path".into()));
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
}
