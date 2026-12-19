//! SolidWorks object streams: the records and their numbers (port of `sw2sc/archive.py`).
//!
//! The feature tree (`Contents/Config-N-ResolvedFeatures`) and the part's main section
//! (`Contents/Config-N`) are written in the layout of the publicly documented MFC `CArchive`
//! object format. Every new class and every new object takes the next number, and later records
//! refer to a class as `0x8000 | number`.
//!
//! - A new class: `FF FF`, u16 schema, u16 name length, ASCII name. It takes one number and its
//!   first object the next.
//! - An object of a class already numbered: `0x8000 | class number`. It takes one number.
//! - Newer files (2015+) start the feature stream with a u32: the number the stream carries on
//!   from. Older files start with a u16 and carry on from `Contents/Config-N` instead.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use regex::bytes::Regex;

use crate::cfb::{u16_at, u32_at};
use crate::swfile::find;

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    /// Where its tag starts in the stream.
    pub offset: usize,
    /// The object's number.
    pub number: i64,
    /// Its class name (`pre<n>` for a class numbered in another section).
    pub cls: String,
    /// The record also brought in the class (its number is `number - 1`).
    pub new_class: bool,
}

fn is_name(b: &[u8]) -> bool {
    // [A-Za-z_][A-Za-z0-9_]*, the whole of it
    !b.is_empty()
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// The number a feature stream carries on from, when its header says (2015+ files).
pub fn start_number(stream: &[u8]) -> Option<i64> {
    if stream.len() >= 6 && stream[4..6] != [0xff, 0xff] && stream.get(6..8) == Some(&[0xff, 0xff][..]) {
        let n = u32_at(stream, 0) as i64;
        return (0 < n && n < 0x7FFF).then_some(n);
    }
    None
}

fn named_after() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s-u)([\x00-\xff][\x80-\xff])([\x00-\xff][\x80-\xff])\xff\xfe\xff").unwrap())
}

/// The number a pre-2015 feature stream carries on from (it continues `Contents/Config-N`'s
/// numbering and doesn't say where). Anchor: the three standard planes are written one after
/// another, Front bringing in `moRefPlane_c` and the next two tagged with its number; the start
/// is the one that gives `moRefPlane_c` that number.
/// A pre-2015 stream with no `moRefPlane_c` of its own (SolidWorks 2012 saves of the NIST CTC
/// set), as `_start_by_fit`: the start past every class number of the section before that lets
/// the most records be told apart in the first 30 kB, where it stands clear of the next best.
fn start_by_fit(stream: &[u8], outside: Option<&HashSet<i64>>) -> Option<i64> {
    let lo = *outside?.iter().max()?;
    let head = &stream[..stream.len().min(30000)];
    let mut scores: Vec<(usize, i64)> = (lo..lo + 500).map(|s| (records(head, Some(s), outside, false).len(), s)).collect();
    scores.sort_by(|a, b| b.cmp(a));
    if (scores[0].0 as f64) < START_FIT_MARGIN * scores[1].0 as f64 {
        // too close to tell (NIST CTC 04): the best few again on 100 kB
        let head = &stream[..stream.len().min(100000)];
        scores = scores[..8].iter().map(|&(_n, s)| (records(head, Some(s), outside, false).len(), s)).collect();
        scores.sort_by(|a, b| b.cmp(a));
    }
    let (best, s) = scores[0];
    if best < 50 || (best as f64) < START_FIT_MARGIN * scores[1].0 as f64 {
        return None;
    }
    Some(s)
}

const START_FIT_MARGIN: f64 = 1.15;

pub fn old_start_number(stream: &[u8], outside: Option<&HashSet<i64>>) -> Option<i64> {
    let Some(i) = find(stream, b"moRefPlane_c", 0) else { return start_by_fit(stream, outside) };
    // moRefPlane_c's number is settled where it is brought in: only the stream up to there is
    // numbered for each start tried
    let head = &stream[..i + b"moRefPlane_c".len()];
    let recs = |s: i64| records(head, Some(s), outside, false);
    let lo = (i + 12).min(stream.len());
    let hi = (i + 3000).min(stream.len());
    let m = named_after().captures(&stream[lo..hi])?;
    let target = (u16_at(m.get(1).unwrap().as_bytes(), 0) & 0x7FFF) as i64;
    let mut s = target;
    let mut seen = HashSet::new();
    for _ in 0..16 {
        let c = *class_numbers(&recs(s)).get("moRefPlane_c")?;
        if c == target {
            return Some(s);
        }
        seen.insert(s);
        s += target - c;
        if seen.contains(&s) || s <= 0 {
            break;
        }
    }
    for s in (1.max(target - 600))..=target {
        if class_numbers(&recs(s)).get("moRefPlane_c") == Some(&target) {
            return Some(s);
        }
    }
    None
}

pub const RESYNC_MAX: i64 = 6;
/// How far a class may have drifted when an object's name says which class it is.
pub const RESYNC_STEM_MAX: i64 = 48;
/// How far below the class a name says (in class numbers) the last confirmed class may be for
/// the classes between to move with it.
pub const RESYNC_CONFIRMED_NEAR: i64 = 24;
/// How far a class may have drifted when an object's feature type (KeyWords) says which it is.
pub const RESYNC_TYPE_MAX: i64 = 160;

/// Feature types (KeyWords, German and English) whose objects are of one class.
const SAME_CLASS: &[&[&str]] = &[&["Basis-Blech", "Zunge", "Base-Flange", "Tab"]];

/// The name of the object whose node tag starts at `at` (`<node> 80 FF FE FF len`, UTF-16).
fn name_at(s: &[u8], at: usize) -> Option<String> {
    if s.get(at + 1) != Some(&0x80) || s.get(at + 2..at + 5) != Some(&[0xff, 0xfe, 0xff][..]) {
        return None;
    }
    let len = *s.get(at + 5)? as usize;
    let raw = s.get(at + 6..at + 6 + 2 * len)?;
    let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16(&units).ok()
}

/// What the name of the object at `at` says about its class: its stem, the name without its
/// trailing number (`Base-Flange2` -> `Base-Flange`; SolidWorks names a feature after its type
/// and a count, so objects of one class share a stem), and the feature type KeyWords gives the
/// name (`types`: name -> type), which also covers a name of the user's own (`R8`). Empty for a
/// name that says nothing (a dimension's `D2`).
fn name_keys_at(s: &[u8], at: usize, types: Option<&HashMap<String, String>>) -> HashSet<String> {
    let Some(name) = name_at(s, at) else { return HashSet::new() };
    let mut keys = HashSet::new();
    // (its first word: in a German part the three planes share it, so they are one class)
    let first = name.split_whitespace().next().unwrap_or("");
    let stem = first.trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
    if stem.chars().count() >= 3 && stem.chars().any(char::is_alphabetic) {
        keys.insert(stem);
    }
    // (a folder's end marker, `Annotations1___EndTag___`, has the folder's type but a class of its own)
    if let Some(t) = types.and_then(|t| t.get(&name)).filter(|_| !name.contains("___EndTag___")) {
        keys.insert(format!("type:{t}"));
        // types SolidWorks builds with one class: a tab is a base flange on a sheet
        if let Some(c) = SAME_CLASS.iter().find(|g| g.contains(&t.as_str())) {
            keys.insert(format!("type:{}", c[0]));
        }
    }
    keys
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Named,
    Handle,
    Component,
}

/// What the bytes after a tag show starts there: a named object (node tag, then `FF FE FF`), a
/// curve handle (u16 id, `FF FF FF FF`, 4 zero bytes) or a component reference such as a plane
/// reference (sub-tag, `02 00`, zero bytes); None when it isn't clear.
fn anchored(s: &[u8], pos: usize) -> Option<Kind> {
    let end = (pos + 14).min(s.len());
    let t = &s[(pos + 2).min(end)..end];
    let g = |a: usize, b: usize| t.get(a..b);
    if g(1, 2) == Some(&[0x80][..]) && g(2, 5) == Some(&[0xff, 0xfe, 0xff][..]) {
        return Some(Kind::Named);
    }
    if g(2, 10) == Some(&[0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0][..]) {
        return Some(Kind::Handle);
    }
    if g(1, 2) == Some(&[0x80][..]) && g(2, 4) == Some(&[0x02, 0x00][..]) && g(4, 12) == Some(&[0u8; 8][..]) {
        return Some(Kind::Component);
    }
    None
}

fn kind_fits(k: Kind, nm: &str) -> bool {
    match k {
        Kind::Named => !nm.ends_with("Handle") && !nm.starts_with("moComp"),
        Kind::Handle => nm.ends_with("Handle"),
        Kind::Component => nm.starts_with("moComp"),
    }
}

fn intro(out: &[Record], number: i64) -> usize {
    out.iter().find(|r| r.new_class && r.number - 1 == number).map_or(0, |r| r.offset)
}

/// Corrects a drifted count: the classes numbered from `start` on, and the records since the
/// first of them came in, move by `delta`.
fn shift_classes(classes: &mut BTreeMap<i64, String>, out: &mut [Record], num: &mut i64, start: i64, delta: i64) {
    *classes = std::mem::take(classes).into_iter().map(|(c, nm)| (if c >= start { c + delta } else { c }, nm)).collect();
    let from = intro(out, start);
    for r in out.iter_mut() {
        if r.number - i64::from(r.new_class) >= start && r.offset >= from {
            r.number += delta;
        }
    }
    *num += delta;
}

/// Every record that can be told apart by its tag, in order, with its number.
///
/// `start` is the number the stream carries on from; by default the header's (2015+), else 0.
/// `outside`: the numbers of the classes written in the section the stream carries on from
/// (pre-2015 files); a tag naming one of them is an object too. Without it every number below
/// `start` is taken as such a class. `resync`: where a real object starts under a tag the count
/// doesn't give a class, the count has drifted and is shifted to fit.
pub fn records(stream: &[u8], start: Option<i64>, outside: Option<&HashSet<i64>>, resync: bool) -> Vec<Record> {
    records_typed(stream, start, outside, resync, None)
}

/// [`records`], with the feature types KeyWords gives the part's feature names (name -> type)
/// to tell an object's class by.
pub fn records_typed(stream: &[u8], start: Option<i64>, outside: Option<&HashSet<i64>>, resync: bool, types: Option<&HashMap<String, String>>) -> Vec<Record> {
    let header = start_number(stream);
    let start = start.or(header);
    let mut pos = if header.is_some() {
        6
    } else if stream.len() > 4 && stream[2..4] == [0xff, 0xff] {
        2
    } else {
        0
    };
    let mut num: i64 = match start {
        Some(s) if s != 0 => s - 1,
        _ => 0,
    };
    let st = start.unwrap_or(0);
    let mut classes: BTreeMap<i64, String> = BTreeMap::new();
    let mut out: Vec<Record> = Vec::new();
    // the name stems each class's named objects have shown, and the highest class number an
    // object has confirmed (a named object under that tag, where the count had it)
    let mut stems: HashMap<String, HashSet<String>> = HashMap::new();
    let mut verified: i64 = st - 1;
    let trace = std::env::var("SW2SC_TRACE_RESYNC").is_ok();
    let n = stream.len();
    while pos + 1 < n {
        if stream[pos] == 0xFF && stream[pos + 1] == 0xFF && pos + 6 < n {
            let ln = u16_at(stream, pos + 4) as usize;
            let end = (pos + 6 + ln).min(n);
            let name = &stream[pos + 6..end];
            if (3..=64).contains(&ln) && is_name(name) {
                num += 1;
                let nm = String::from_utf8_lossy(name).into_owned();
                classes.insert(num, nm.clone());
                num += 1;
                let keys = name_keys_at(stream, pos + 6 + ln, types);
                if !keys.is_empty() {
                    stems.entry(nm.clone()).or_default().extend(keys);
                }
                out.push(Record { offset: pos, number: num, cls: nm, new_class: true });
                pos += 6 + ln;
                continue;
            }
        }
        let tag = u16_at(stream, pos);
        let k = (tag & 0x7FFF) as i64;
        let real_tag = tag & 0x8000 != 0 && tag != 0xFFFF;
        let kind = if resync && real_tag && !classes.contains_key(&k) { anchored(stream, pos) } else { None };
        // a named object under a tag the count gives a class no named object has shown, whose
        // feature type (KeyWords) is an earlier class's: the count is short by the difference.
        // (A type is the user's word for the feature, so it is trusted further than a stem)
        let typed_drift = if resync && real_tag && types.is_some() && classes.contains_key(&k) && !stems.contains_key(&classes[&k]) && anchored(stream, pos) == Some(Kind::Named) {
            let keys: HashSet<String> = name_keys_at(stream, pos + 2, types).into_iter().filter(|s| s.starts_with("type:")).collect();
            classes
                .iter()
                .filter(|(c, nm)| kind_fits(Kind::Named, nm) && **c >= st && **c < k && k - **c <= RESYNC_TYPE_MAX && stems.get(*nm).is_some_and(|x| !x.is_disjoint(&keys)))
                .map(|(c, _)| *c)
                .max()
        } else {
            None
        };
        if let Some(x) = typed_drift {
            if trace {
                eprintln!("resync at {pos}: tag {k} is {}, which shows no names; the type says {}@{x}", classes[&k], classes[&x]);
            }
            let start = if x - verified <= RESYNC_CONFIRMED_NEAR {
                classes.keys().copied().filter(|c| *c > verified && *c >= st && *c <= x).min().unwrap_or(x)
            } else {
                x
            };
            shift_classes(&mut classes, &mut out, &mut num, start, k - x);
            verified = verified.max(k);
        }
        if let Some(kind) = kind {
            // a real object starts here, so k is a class number: the count has drifted (tag-like
            // bytes inside data were counted, or objects missed). The class it is: one whose
            // named objects share this one's name stem, else the nearest of the right kind
            let stem = if kind == Kind::Named { name_keys_at(stream, pos + 2, types) } else { HashSet::new() };
            let shares = |nm: &String| stems.get(nm).is_some_and(|x| !x.is_disjoint(&stem));
            let by_stem = classes
                .iter()
                // (only where the count is short: objects it missed; two classes can share a
                // stem, an attribute's and its body's, and a count too long is the nearest's)
                .filter(|(c, nm)| kind_fits(kind, nm) && **c >= st && **c < k && k - **c <= RESYNC_STEM_MAX && shares(nm))
                .map(|(c, _)| *c)
                .min_by_key(|c| ((c - k).abs(), *c));
            // near it, either way, a class whose objects share the stem; then the nearest
            let near = classes
                .iter()
                .filter(|(c, nm)| kind_fits(kind, nm) && **c >= st && (**c - k).abs() <= RESYNC_MAX)
                .map(|(c, nm)| (*c, shares(nm)))
                .min_by_key(|(c, same)| (!*same, (c - k).abs(), *c))
                .map(|(c, _)| c);
            if trace {
                let cands: Vec<String> = classes
                    .iter()
                    .filter(|(c, nm)| kind_fits(kind, nm) && **c >= st && (**c - k).abs() <= RESYNC_STEM_MAX)
                    .map(|(c, nm)| format!("{nm}@{c}"))
                    .collect();
                eprintln!("resync at {pos}: tag {k} unknown ({kind:?}, stem {stem:?}); by stem {by_stem:?}, nearest {near:?}; verified {verified}; candidates {cands:?}");
            }
            if let Some(x) = by_stem.or(near).filter(|x| *x != k) {
                // with the name to go by, the drift happened after the last class confirmed:
                // every class brought in since moves (without, only the class taken and later).
                // Only where that confirmation is near: objects of few kinds confirm, and an old
                // one says little (a sketch read right before would move too)
                let start = if by_stem.is_some() && x - verified <= RESYNC_CONFIRMED_NEAR {
                    classes.keys().copied().filter(|c| *c > verified && *c >= st && *c <= x).min().unwrap_or(x)
                } else {
                    x
                };
                shift_classes(&mut classes, &mut out, &mut num, start, k - x);
                if by_stem.is_some() {
                    verified = verified.max(k);
                }
            }
        }
        let k_known = classes.contains_key(&k);
        let k_outside = st != 0 && 0 < k && k < st && outside.is_none_or(|o| o.contains(&k));
        if resync && real_tag && !k_known && !k_outside && types.is_some() && anchored(stream, pos) == Some(Kind::Named) {
            // a named object under a tag no class has, too far off for the count to be moved: where
            // its feature type (KeyWords) is one class's alone, it is an object of that class (the
            // count is left as it is)
            let keys: HashSet<String> = name_keys_at(stream, pos + 2, types).into_iter().filter(|s| s.starts_with("type:")).collect();
            let by_type: Vec<&String> = classes.values().filter(|nm| kind_fits(Kind::Named, nm) && stems.get(*nm).is_some_and(|x| !x.is_disjoint(&keys))).collect();
            if !keys.is_empty() && by_type.len() == 1 {
                if trace {
                    eprintln!("resync at {pos}: tag {k} unknown; its type {keys:?} is {}'s", by_type[0]);
                }
                out.push(Record { offset: pos, number: num, cls: by_type[0].clone(), new_class: false });
                pos += 2;
                continue;
            }
        }
        if resync && real_tag && k_known && k > verified {
            // an object of the right kind where the count expects its class confirms the count
            // up to where that class came in; a named one, unless its name is another class's
            match anchored(stream, pos) {
                Some(Kind::Named) if kind_fits(Kind::Named, &classes[&k]) => {
                    let s = name_keys_at(stream, pos + 2, types);
                    let other = stems.iter().any(|(c, x)| *c != classes[&k] && !x.is_disjoint(&s));
                    if !other {
                        stems.entry(classes[&k].clone()).or_default().extend(s);
                        verified = k;
                    }
                }
                Some(kd) if kd != Kind::Named && kind_fits(kd, &classes[&k]) => verified = k,
                _ => {}
            }
        } else if resync && real_tag && k_known {
            let s = name_keys_at(stream, pos + 2, types);
            if !s.is_empty() && !stems.iter().any(|(c, x)| *c != classes[&k] && !x.is_disjoint(&s)) {
                stems.entry(classes[&k].clone()).or_default().extend(s);
            }
        }
        if real_tag && (k_known || k_outside) {
            num += 1;
            let cls = classes.get(&k).cloned().unwrap_or_else(|| format!("pre{k}"));
            out.push(Record { offset: pos, number: num, cls, new_class: false });
            pos += 2;
            continue;
        }
        pos += 1;
    }
    out
}

/// Each class brought in by the stream and its number.
pub fn class_numbers(recs: &[Record]) -> HashMap<String, i64> {
    recs.iter().filter(|r| r.new_class).map(|r| (r.cls.clone(), r.number - 1)).collect()
}
