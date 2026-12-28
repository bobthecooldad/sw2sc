//! Which features SolidWorks shows and hides, from the part's display states.
//!
//! `ThirdPtyStore/VisualStates` keeps one record per feature with a state of its own:
//!
//! * class `moCompFeature_c` (its declaration, then the class number with the top bit set), a
//!   class number, 43 zero bytes, 16 bytes of FF, 8 zero bytes;
//!   (16 zero bytes in older files; some files have the id straight after the 43);
//! * u32 feature id, u32 stamp, u32 number of display states;
//! * per display state: u32 its number from 1, u32 2, the visual properties object, the visual
//!   state object. Each is an object number, or a class number with the top bit set and the
//!   object's bytes.
//!
//! Ahead of them `visStateKeyData_c` names the display states: u32 5, u32, u32 number of entries,
//! u32 0, then per configuration with states three u32: the number of its active display state,
//! 1, and another; then per state its name (`FF FE FF`, length, UTF-16) and u32 the number of the
//! configuration it belongs to.
//!
//! A visual state object (`visStateVisualStateAttribute_c`) is five u32: 1, shown (1) or hidden
//! (0), 6, 1, 0. A part has one of each at most, so an object number says which it is.
//! sw2sc/visibility.py has all but the active display state.
use std::collections::HashSet;

use serde_json::{json, Value};

use crate::features::Feature;

pub const STREAM: &str = "ThirdPtyStore/VisualStates";
const FEATURE: &[u8] = b"\xff\xff\x01\x00\x0f\x00moCompFeature_c";
const STATE: &[u8] = b"visStateVisualStateAttribute_c";
const NEW: u16 = 0x8000;

fn u16_at(b: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(p..p + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(p..p + 4)?.try_into().ok()?))
}

/// Whether the visual state object at `p` is shown.
fn state_at(b: &[u8], p: usize) -> Option<bool> {
    let v: Vec<u32> = (0..5).map_while(|k| u32_at(b, p + 4 * k)).collect();
    match v[..] {
        [1, shown @ (0 | 1), 6, 1, 0] => Some(shown == 1),
        _ => None,
    }
}

fn places(b: &[u8], what: &[u8]) -> Vec<usize> {
    b.windows(what.len()).enumerate().filter(|(_, w)| *w == what).map(|(p, _)| p).collect()
}

/// The number (from 0) of configuration `config`'s active display state, None where the names'
/// header doesn't say.
fn active_state(b: &[u8], config: u32) -> Option<usize> {
    const KEYS: &[u8] = b"visStateKeyData_c";
    const NAME: &[u8] = b"\xff\xfe\xff";
    let at = *places(b, KEYS).first()? + KEYS.len();
    let (version, entries, zero) = (u32_at(b, at)?, u32_at(b, at + 8)? as usize, u32_at(b, at + 12)?);
    if version != 5 || zero != 0 || !(1..=1024).contains(&entries) {
        return None;
    }
    let mut active = Vec::new();
    for k in 0..entries {
        let p = at + 16 + 12 * k;
        let state = u32_at(b, p)? as usize;
        if state == 0 || u32_at(b, p + 4)? != 1 {
            return None;
        }
        active.push(state);
    }
    // (a last u32 follows the entries)
    let mut name = at + 20 + 12 * entries;
    if b.get(name..name + 3)? != NAME {
        return None;
    }
    if let [only] = active[..] {
        return Some(only - 1);
    }
    // each state's configuration, in the states' order
    let mut owners = Vec::new();
    while owners.len() < *active.iter().max()? {
        let end = name + 4 + 2 * *b.get(name + 3)? as usize;
        owners.push(u32_at(b, end)?);
        if owners.len() < *active.iter().max()? {
            name = end + b.get(end..)?.windows(3).take(64).position(|w| w == NAME)?;
        }
    }
    let mine: Vec<usize> = active.iter().copied().filter(|&s| owners[s - 1] == config).collect();
    match mine[..] {
        [state] => Some(state - 1),
        _ => None,
    }
}

/// The ids of the features hidden in configuration `config`'s active display state, or, where that
/// isn't recorded, in every display state. Empty where any of it reads otherwise than the layout
/// above, or no state is recorded.
pub fn hidden_features(b: &[u8], config: u32) -> HashSet<u32> {
    read(b, active_state(b, config)).unwrap_or_default()
}

fn read(b: &[u8], active: Option<usize>) -> Option<HashSet<u32>> {
    let first_at = places(b, STATE).first()? + STATE.len();
    let first = state_at(b, first_at)?;
    let declared = places(b, FEATURE);
    let [start] = declared[..] else { return None };
    let start = start + FEATURE.len();
    // the only other visual state object, written out where it is first used
    let others: Vec<usize> = (first_at + 20..b.len().saturating_sub(19))
        .filter(|&p| b[p] == 1 && state_at(b, p).is_some() && u16_at(b, p - 2).is_some_and(|t| t & NEW != 0))
        .collect();
    let [other] = others[..] else { return None };
    if state_at(b, other)? == first {
        return None;
    }
    let class = u16_at(b, other - 2)?;
    let mut tags = HashSet::new();
    let mut hidden = HashSet::new();
    let (id, states) = record(b, start, class, first)?;
    let is_hidden = |shown: &[bool]| match active.and_then(|n| shown.get(n)) {
        Some(shown) => !shown,
        None => shown.iter().all(|s| !s),
    };
    if is_hidden(&states) {
        hidden.insert(id);
    }
    for p in start + 1..b.len() {
        let Some((id, shown)) = record(b, p, class, first).filter(|r| r.1.len() == states.len()) else { continue };
        tags.insert(u16_at(b, p - 2)?);     // this class again, not a face's or a body's
        if is_hidden(&shown) {
            hidden.insert(id);
        }
    }
    (tags.len() <= 1).then_some(hidden)
}

/// A feature's id and whether it is shown in each display state, None where not such a record.
fn record(b: &[u8], at: usize, class: u16, first_shown: bool) -> Option<(u32, Vec<bool>)> {
    let head = b.get(at..at + 45)?;
    if !(0x80..0xff).contains(&head[1]) || head[2..].iter().any(|v| *v != 0) {
        return None;
    }
    let block = b.get(at + 45..at + 69).is_some_and(|x| x[..16].iter().all(|v| *v == 0xff) && x[16..].iter().all(|v| *v == 0));
    let mut id_at = at + if block { 69 } else { 45 };
    // older files have 8 more zero bytes before the id
    if block && u32_at(b, id_at)? == 0 && u32_at(b, id_at + 4)? == 0 {
        id_at += 8;
    }
    let (id, count) = (u32_at(b, id_at)?, u32_at(b, id_at + 8)?);
    if id == 0 || !(1..=1024).contains(&count) {
        return None;
    }
    let mut at = id_at + 12;
    let mut shown = Vec::new();
    for n in 1..=count {
        if (u32_at(b, at)?, u32_at(b, at + 4)?) != (n, 2) {
            return None;
        }
        let properties = u16_at(b, at + 8)?;
        at += 10;
        if properties & NEW != 0 {
            // one of its own, without colours
            if b.get(at..at + 6)? != [1, 0, 0, 0, 0, 0] {
                return None;
            }
            at += 6;
        }
        let state = u16_at(b, at)?;
        at += 2;
        if state == class {
            shown.push(state_at(b, at)?);
            at += 20;
        } else if state & NEW != 0 || state == 0 {
            return None;
        } else {
            shown.push((state == (class & !NEW) + 1) == first_shown);
        }
    }
    Some((id, shown))
}

/// The sketches a sweep, loft or rib uses, at any depth of its fields.
fn used_sketches(v: &Value, out: &mut Vec<Value>) {
    match v {
        Value::Object(o) => o.iter().for_each(|(k, v)| match k.as_str() {
            "sketch" | "path_sketch" if v.is_number() => out.push(v.clone()),
            _ => used_sketches(v, out),
        }),
        Value::Array(a) => a.iter().for_each(|v| used_sketches(v, out)),
        _ => {}
    }
}

/// Hides in the design the sketches SolidWorks hides, and those a split cuts with or a sweep, loft
/// or rib is made from (SolidWorks takes them into the feature; SolidCraft would go on drawing
/// them, where it puts away an extrude's or a revolve's itself).
pub fn hide_sketches(design: &mut Value, feats: &[Feature]) {
    let names: HashSet<&str> = feats.iter().filter(|f| f.kind == "sketch" && f.hidden).map(|f| f.name.as_str()).collect();
    let mut taken = Vec::new();
    design["features"].as_array().into_iter().flatten()
        .filter(|g| ["split", "sweep", "loft", "rib"].iter().any(|t| g["type"] == *t))
        .for_each(|g| used_sketches(g, &mut taken));
    let ids: Vec<Value> = design["features"].as_array().into_iter().flatten()
        .filter(|g| g["type"] == "sketch" && (taken.contains(&g["id"]) || g["name"].as_str().is_some_and(|n| names.contains(n))))
        .map(|g| g["id"].clone())
        .collect();
    if !ids.is_empty() {
        design["visibility"]["hidden_sketches"] = json!(ids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOWN: u16 = 5;
    const HIDDEN: u16 = 9;

    fn state(shown: u32) -> Vec<u8> {
        [1, shown, 6, 1, 0].iter().flat_map(|v: &u32| v.to_le_bytes()).collect()
    }

    /// `own`: the state objects its records write out themselves; a state is an object number.
    fn stream(records: &[(u32, Vec<u16>)], written: u32) -> Vec<u8> {
        let mut b = vec![0u8; 8];
        b.extend(b"\xff\xff\x01\x00\x1e\x00");
        b.extend(STATE);
        b.extend(state(1));
        let mut out = false;
        for (n, (id, states)) in records.iter().enumerate() {
            if n == 0 { b.extend(FEATURE) } else { b.extend(0x8006u16.to_le_bytes()) }
            b.extend(0x8002u16.to_le_bytes());
            b.extend([0; 43]);
            b.extend([0xff; 16]);
            b.extend([0; 8]);
            for v in [*id, 77, states.len() as u32] { b.extend(v.to_le_bytes()) }
            for (k, s) in states.iter().enumerate() {
                b.extend((k as u32 + 1).to_le_bytes());
                b.extend(2u32.to_le_bytes());
                b.extend(3u16.to_le_bytes());
                if *s == HIDDEN && !out {
                    out = true;
                    b.extend((NEW | (SHOWN - 1)).to_le_bytes());
                    b.extend(state(written));
                } else {
                    b.extend(s.to_le_bytes());
                }
            }
        }
        b
    }

    #[test]
    fn a_feature_hidden_in_every_display_state_is_hidden() {
        let records = [(20, vec![SHOWN, SHOWN]), (21, vec![HIDDEN, HIDDEN]), (22, vec![SHOWN, HIDDEN]), (23, vec![HIDDEN, HIDDEN])];
        assert_eq!(hidden_features(&stream(&records, 0), 0), HashSet::from([21, 23]));
        // the first record writes the hidden state out itself
        assert_eq!(hidden_features(&stream(&records[1..], 0), 0), HashSet::from([21, 23]));
    }

    /// The names' header: each entry's active state, then each state's configuration.
    fn names(active: &[u32], owners: &[u32]) -> Vec<u8> {
        let mut b = b"visStateKeyData_c".to_vec();
        for v in [5, 1, active.len() as u32, 0] { b.extend(v.to_le_bytes()) }
        for s in active {
            for v in [*s, 1, *s] { b.extend(v.to_le_bytes()) }
        }
        b.extend(1u32.to_le_bytes());
        for owner in owners {
            b.extend([0xff, 0xfe, 0xff, 1, b'A', 0]);
            for v in [*owner, 0, 0, 0] { b.extend(v.to_le_bytes()) }
        }
        b
    }

    #[test]
    fn the_active_display_state_of_the_configuration_decides() {
        let records = [(20, vec![SHOWN, HIDDEN]), (21, vec![HIDDEN, SHOWN])];
        let states = stream(&records, 0);
        let with = |header: Vec<u8>| [header, states.clone()].concat();
        assert_eq!(hidden_features(&with(names(&[2], &[0, 0])), 0), HashSet::from([20]));
        assert_eq!(hidden_features(&with(names(&[1], &[0, 0])), 0), HashSet::from([21]));
        // one state each: the second configuration's is the second
        assert_eq!(hidden_features(&with(names(&[1, 2], &[0, 1])), 1), HashSet::from([20]));
        // no entry for this configuration: only what every state hides
        assert!(hidden_features(&with(names(&[1, 2], &[0, 1])), 7).is_empty());
    }

    #[test]
    fn a_display_state_record_read_otherwise_hides_nothing() {
        let records = [(20, vec![SHOWN]), (21, vec![HIDDEN])];
        assert!(hidden_features(&[], 0).is_empty());
        assert!(hidden_features(&stream(&records, 1), 0).is_empty());      // no hidden state
        let whole = stream(&records, 0);
        assert!(hidden_features(&whole[..whole.len() - 1], 0).is_empty()); // cut short
        let mut twice = whole.clone();
        twice.extend(FEATURE);
        assert!(hidden_features(&twice, 0).is_empty());
    }

    #[test]
    fn only_the_hidden_sketches_are_hidden_in_the_design() {
        let mut feats = vec![Feature::new("sketch", "A", 0, ""), Feature::new("sketch", "B", 1, ""), Feature::new("boss", "C", 2, "")];
        let mut d = json!({"features": [{"id": 4, "type": "sketch", "name": "A"}, {"id": 5, "type": "sketch", "name": "B"}, {"id": 6, "type": "extrude", "name": "C"}]});
        hide_sketches(&mut d, &feats);
        assert!(d.get("visibility").is_none());
        feats[1].hidden = true;
        feats[2].hidden = true;
        hide_sketches(&mut d, &feats);
        assert_eq!(d["visibility"], json!({"hidden_sketches": [5]}));
    }

    #[test]
    fn the_sketches_a_sweep_or_loft_is_made_from_are_hidden() {
        let sketch = |id: u32| json!({"id": id, "type": "sketch", "name": id.to_string()});
        let mut d = json!({"features": [sketch(1), sketch(2), sketch(3), sketch(4), sketch(5),
            {"id": 6, "type": "sweep", "name": "S", "sketch": 1, "path_sketch": 2},
            {"id": 7, "type": "loft", "name": "L", "sections": [{"sketch": 3}], "rails": [{"sketch": 4}]},
            {"id": 8, "type": "extrude", "name": "E", "sketch": 5}]});
        hide_sketches(&mut d, &[]);
        assert_eq!(d["visibility"], json!({"hidden_sketches": [1, 2, 3, 4]}));
    }
}
