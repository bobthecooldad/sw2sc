//! An extrusion's direction flag and end condition, from its `moEndSpec_c` record (port of
//! `sw2sc/extrudeends.py`).
//!
//! The checked layout, from the start of the object's data:
//!
//! ```text
//! +0   u16 0
//! +2   u16 1
//! +4   six zero bytes
//! +10  u32 direction flag, 0 or 1
//! +14  two zero bytes
//! +16  u32 end type
//! +20  u32 0
//! +24  for an end with a dimension: the class tag of that dimension, eight zero bytes, and at
//!      +42 `ff ff 00 00 01 ff ff ff ff` (or `03` for the `01`);
//!      for an end without a depth: four zero bytes, then `01 00` or `01 01` at +28
//! ```
//!
//! The object starts after its class declaration, or after its class tag where the class was
//! declared earlier. All of a file's later end specs carry the same tag. The flag is read by this
//! layout and not by the record list, whose class numbers can drift.
//!
//! Flag 0 is the default side: along the sketch normal for a boss, against it for a cut. Flag 1
//! is the other side. The rebuild search uses this as an order, and still compares the solid.

use std::collections::BTreeMap;

use super::{feature_stream, Feature};
use crate::swfile::SwFile;

const DECLARED: &[u8] = b"\x0b\x00moEndSpec_c";
const HEAD: [u8; 10] = [0, 0, 1, 0, 0, 0, 0, 0, 0, 0];

/// One end spec: its class tag (none where the class is declared there), its direction flag and
/// its end type.
type EndSpec = (Option<u16>, bool, i32);

fn u32_at(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}

/// Every end spec of the checked layout in a feature's bytes.
fn end_specs(b: &[u8], start: usize, end: usize) -> Vec<EndSpec> {
    let end = end.min(b.len());
    let mut out = Vec::new();
    for at in start + 2..end.saturating_sub(50) {
        if b[at..at + 10] != HEAD {
            continue;
        }
        let (flag, kind) = (u32_at(b, at + 10), u32_at(b, at + 16));
        let tag = u16::from_le_bytes([b[at - 2], b[at - 1]]);
        let declared = b[..at].ends_with(DECLARED);
        if flag > 1 || b[at + 14..at + 16] != [0, 0] || kind > 9 || u32_at(b, at + 20) != 0 || !(declared || tag & 0x8000 != 0 && tag != 0xffff) {
            continue;
        }
        let depth = b[at + 25] & 0x80 != 0
            && b[at + 26..at + 34] == [0; 8]
            && b[at + 42..at + 46] == [0xff, 0xff, 0, 0]
            && matches!(b[at + 46], 1 | 3)
            && b[at + 47..at + 51] == [0xff; 4];
        let plain = b[at + 24..at + 28] == [0; 4] && b[at + 28] == 1 && b[at + 29] < 2;
        if depth || plain {
            out.push(((!declared).then_some(tag), flag == 1, kind as i32));
        }
    }
    out
}

/// Give each extrusion the direction flag its file records, and its end type where the record
/// list didn't give one. A feature with no spec of the checked layout, with two of them, or with
/// a class tag other than the file's usual one is left as it was read.
pub fn annotate(sw: &SwFile, feats: &mut [Feature]) {
    let Some(b) = feature_stream(sw).and_then(|s| sw.streams.get(&s)) else { return };
    annotate_from(b, feats);
}

fn annotate_from(b: &[u8], feats: &mut [Feature]) {
    let offsets: std::collections::BTreeSet<usize> = feats.iter().map(|f| f.offset).collect();
    let mut found: Vec<(usize, EndSpec)> = Vec::new();
    for (i, f) in feats.iter().enumerate().filter(|(_, f)| matches!(f.kind.as_str(), "boss" | "cut")) {
        let end = offsets.range(f.offset + 1..).next().copied().unwrap_or(b.len());
        if let [spec] = end_specs(b, f.offset, end)[..] {
            found.push((i, spec));
        }
    }
    let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
    for tag in found.iter().filter_map(|(_, s)| s.0) {
        *counts.entry(tag).or_default() += 1;
    }
    let usual = counts.iter().min_by_key(|(tag, n)| (usize::MAX - **n, **tag)).map(|(tag, _)| *tag);
    for (i, (tag, reverse, kind)) in found {
        if tag.is_some() && tag != usual {
            continue;
        }
        let f = &mut feats[i];
        if f.end_type.is_none() {
            set_end(f, kind);
        }
        if f.end_type == Some(kind) {
            f.reverse_direction = Some(reverse);
        }
    }
}

/// What the reader does with an end type it finds in the record list.
fn set_end(f: &mut Feature, kind: i32) {
    if kind == 3 {
        return; // up to a vertex: the point it names isn't read here
    }
    f.end_type = Some(kind);
    match kind {
        // up to the next face: a length parameter it carries is a leftover
        2 => {
            f.through_all = false;
            f.depth_mm = None;
        }
        6 => f.mid_plane = true,
        9 => {
            f.through_all = true;
            f.mid_plane = true;
            f.depth_mm = None;
        }
        _ => {}
    }
}

/// The side of its sketch the file records for an extrusion made as `operation`, or None.
pub fn recorded_direction(f: &Feature, operation: Option<&str>) -> Option<&'static str> {
    let reverse = f.reverse_direction.filter(|_| !f.mid_plane)?;
    let cut = operation.map_or(f.kind == "cut", |o| o == "cut");
    Some(if reverse == cut { "positive" } else { "negative" })
}

/// One way to extrude: its direction, its span and the height of its start, where they are given.
pub type Way = (&'static str, Option<f64>, Option<f64>);

/// An extrusion's ways in the order to try them. The recorded direction comes before the others,
/// except that a symmetric choice already put first (two recorded sides, for one) stays first. A
/// start inferred from the solid built so far stands in for a sketch plane the file didn't give,
/// so it comes after those on the sketch's own plane.
pub fn order_ways(f: &Feature, operation: Option<&str>, ways: &mut [Way]) {
    let side = recorded_direction(f, operation);
    let symmetric = ways.first().is_some_and(|w| w.0 == "symmetric");
    ways.sort_by_key(|w| (side.is_some_and(|s| w.0 != s && !(symmetric && w.0 == "symmetric")), w.2.is_some()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(flag: u8, kind: u8, depth: bool) -> Vec<u8> {
        let mut d = vec![0x12, 0x80, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, flag, 0, 0, 0, 0, 0, kind, 0, 0, 0, 0, 0, 0, 0];
        if depth {
            d.extend([0x31, 0x82, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x20, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0, 0, 1, 0xff, 0xff, 0xff, 0xff]);
        } else {
            d.extend([0, 0, 0, 0, 1, 0, 0, 1]);
        }
        d.resize(80, 0);
        d
    }

    fn extrude(kind: &str, at: usize) -> Feature {
        Feature { kind: kind.into(), name: format!("F{at}"), offset: at, ..Feature::default() }
    }

    #[test]
    fn end_specs_need_the_whole_layout() {
        assert_eq!(end_specs(&spec(1, 0, true), 0, 80), vec![(Some(0x8012), true, 0)]);
        assert_eq!(end_specs(&spec(0, 1, false), 0, 80), vec![(Some(0x8012), false, 1)]);
        let mut declared = b"\xff\xff\x01\x00\x0b\x00moEndSpec_c".to_vec();
        declared.extend(&spec(1, 0, true)[2..]);
        assert_eq!(end_specs(&declared, 0, declared.len()), vec![(None, true, 0)]);
        for (at, value) in [(1, 0), (4, 0), (12, 2), (18, 12), (22, 2), (44, 0), (48, 2)] {
            let mut bad = spec(1, 0, true);
            bad[at] = value;
            assert!(end_specs(&bad, 0, 80).is_empty(), "{at}");
        }
        assert!(end_specs(&spec(1, 0, true), 0, 52).is_empty());
    }

    #[test]
    fn annotate_keeps_what_the_record_list_gave() {
        let mut other = spec(1, 0, true);
        other[0] = 0x13;
        let b = [spec(1, 0, true), spec(0, 2, false), spec(1, 0, true), other, [spec(1, 0, true), spec(0, 0, true)].concat()].concat();
        let mut feats = vec![extrude("boss", 0), extrude("cut", 80), extrude("boss", 160), extrude("cut", 240), extrude("cut", 320)];
        feats[1].through_all = true;
        feats[2].end_type = Some(6);
        annotate_from(&b, &mut feats);
        assert_eq!((feats[0].end_type, feats[0].reverse_direction), (Some(0), Some(true)));
        assert_eq!((feats[1].end_type, feats[1].through_all, feats[1].reverse_direction), (Some(2), false, Some(false)));
        assert_eq!((feats[2].end_type, feats[2].reverse_direction), (Some(6), None));
        assert_eq!((feats[3].end_type, feats[3].reverse_direction), (None, None)); // another tag
        assert_eq!((feats[4].end_type, feats[4].reverse_direction), (None, None)); // two specs
    }

    #[test]
    fn a_cut_goes_against_the_normal_by_default() {
        let mut f = extrude("cut", 0);
        assert_eq!(recorded_direction(&f, None), None);
        f.reverse_direction = Some(false);
        assert_eq!(recorded_direction(&f, None), Some("negative"));
        assert_eq!(recorded_direction(&f, Some("join")), Some("positive"));
        f.reverse_direction = Some(true);
        assert_eq!(recorded_direction(&f, None), Some("positive"));
        f.mid_plane = true;
        assert_eq!(recorded_direction(&f, None), None);
    }

    #[test]
    fn recorded_sides_and_the_sketch_plane_come_first() {
        let ways = || vec![("positive", None, None), ("positive", None, Some(5.0)), ("negative", None, None), ("negative", None, Some(5.0)), ("symmetric", None, None)];
        let mut f = extrude("cut", 0);
        let mut w = ways();
        order_ways(&f, None, &mut w);
        assert_eq!(w, vec![("positive", None, None), ("negative", None, None), ("symmetric", None, None), ("positive", None, Some(5.0)), ("negative", None, Some(5.0))]);
        f.reverse_direction = Some(false);
        order_ways(&f, None, &mut w);
        assert_eq!(w, vec![("negative", None, None), ("negative", None, Some(5.0)), ("positive", None, None), ("symmetric", None, None), ("positive", None, Some(5.0))]);
        let mut both = vec![("symmetric", Some(20.0), None), ("positive", None, None), ("negative", None, None)];
        order_ways(&f, None, &mut both);
        assert_eq!(both, vec![("symmetric", Some(20.0), None), ("negative", None, None), ("positive", None, None)]);
    }
}
