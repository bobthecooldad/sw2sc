//! Where an extrusion starts, which way it goes and how it ends (port of `sw2sc/extrudeends.py`).
//!
//! The end condition and a direction flag come from its `moEndSpec_c` record.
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
//!
//! A depth parameter (named D1, or D2 for a second side) says more. After its name marker it has:
//!
//! ```text
//! +30  double, the depth in metres
//! +61  six doubles, the two points the dimension measures between, in the model's own space
//!
//! Files saved by 2016 or earlier (version 6000 to 9000) lack two empty texts there: the depth is
//! at +26 and the points at +55. Files of version 5000 have them at +22 and +51.
//! ```
//!
//! The first point lies on the sketch's plane and the second on the end face, so together they
//! give the plane and the signed direction. The second can sit a little to one side: only its
//! distance along the plane's normal equals the depth.
//!
//! Whether a boss joins the bodies it touches ("Merge result") is a u32 just before its record's
//! `moFromEndSpec_c` object, 1 where it does:
//!
//! ```text
//! -12  u32 the setting, then eight zero bytes (files saved by 2017 or later, version 10000)
//! -8   u32 the setting, then four zero bytes (older ones)
//! +0   the class declaration, or its class tag, then twenty zero bytes
//! ```
//!
//! The same object holds the extrusion's "From" condition. A u32 follows its class tag: 0 for the
//! sketch's plane (the twenty zero bytes), 1 for a surface, face or plane and 2 for a vertex, each
//! followed by the reference it names.
//!
//! That object is the extrusion's last. All of a file's later ones carry the same tag, which is
//! told from other tags by what follows such a record: the start of another named object.

use std::collections::{BTreeMap, BTreeSet};

use super::{feature_stream, Feature, Frame, Sketch, GUSSET, V3};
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
        // (not the one a "From: Offset" object holds, after its tag and setting)
        if b[at..at + 10] != HEAD || from_offset_at(b, at - 2) {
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
    let offsets = own_offsets(feats);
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
    annotate_depths(b, feats, &offsets);
    inherit_shared_planes(feats);
    annotate_merges(b, feats, &offsets);
    normalize_through_all(feats);
}

/// Some end-spec records arrive after the feature's depth has been read. For type 1,
/// that stored distance is not the finite extent of the through-all feature.
fn normalize_through_all(feats: &mut [Feature]) {
    for f in feats {
        if matches!(f.kind.as_str(), "boss" | "cut") && f.end_type == Some(1) {
            f.through_all = true;
            f.depth_mm = None;
        }
    }
}

const FROM_END: &[u8] = b"\xff\xff\x01\x00\x0f\x00moFromEndSpec_c";
/// 1e-5, or eight zero bytes, near the object's end.
const WEIGHT: [u8; 8] = [0xf1, 0x68, 0xe3, 0x88, 0xb5, 0xf8, 0xe4, 0x3e];

#[cfg(test)]
mod through_all_normalization_tests {
    use super::{normalize_through_all, Feature};

    #[test]
    fn type_one_normalizes_and_other_end_types_remain_unchanged() {
        let mut feats = vec![
            Feature { kind: "cut".into(), end_type: Some(1), depth_mm: Some(5.0), ..Default::default() },
            Feature { kind: "boss".into(), end_type: Some(1), depth_mm: Some(3.0), ..Default::default() },
            Feature { kind: "cut".into(), end_type: Some(0), depth_mm: Some(53.0), ..Default::default() },
            Feature { kind: "cut".into(), end_type: Some(2), depth_mm: Some(4.0), ..Default::default() },
            Feature { kind: "cut".into(), end_type: Some(3), depth_mm: None, through_all: false, ..Default::default() },
            Feature { kind: "boss".into(), end_type: Some(4), depth_mm: None, through_all: false, ..Default::default() },
            Feature { kind: "boss".into(), end_type: Some(5), depth_mm: Some(2.0), through_all: false, ..Default::default() },
            Feature { kind: "boss".into(), end_type: Some(6), depth_mm: Some(10.0), mid_plane: true, through_all: false, ..Default::default() },
            Feature { kind: "boss".into(), end_type: Some(7), depth_mm: Some(8.0), through_all: false, ..Default::default() },
            Feature { kind: "cut".into(), end_type: Some(9), depth_mm: None, mid_plane: true, through_all: true, ..Default::default() },
            Feature { kind: "sweep".into(), end_type: Some(1), depth_mm: Some(6.0), through_all: false, ..Default::default() },
        ];
        normalize_through_all(&mut feats);
        assert_eq!((feats[0].through_all, feats[0].depth_mm), (true, None));
        assert_eq!((feats[1].through_all, feats[1].depth_mm), (true, None));
        assert_eq!((feats[2].through_all, feats[2].depth_mm), (false, Some(53.0)));
        assert_eq!((feats[3].through_all, feats[3].depth_mm), (false, Some(4.0)));
        assert_eq!((feats[4].through_all, feats[4].depth_mm), (false, None));
        assert_eq!((feats[5].through_all, feats[5].depth_mm), (false, None));
        assert_eq!((feats[6].through_all, feats[6].depth_mm), (false, Some(2.0)));
        assert_eq!((feats[7].through_all, feats[7].depth_mm), (false, Some(10.0)));
        assert_eq!((feats[8].through_all, feats[8].depth_mm), (false, Some(8.0)));
        assert_eq!((feats[9].through_all, feats[9].depth_mm), (true, None));
        assert_eq!((feats[10].through_all, feats[10].depth_mm), (false, Some(6.0)));
    }
}

/// Whether a class declaration, or the tags and the name of an object, start at `p`.
fn named_object_at(b: &[u8], p: usize) -> bool {
    let Some(x) = b.get(p..p + 7) else { return false };
    if x[..2] == [0xff, 0xff] {
        return x[3] == 0 && x[5] == 0 && x[6].is_ascii_alphabetic();
    }
    x[1] >= 0x80 && x[3] >= 0x80 && x[4..] == [0xff, 0xfe, 0xff]
}

/// Each place in the range that has the layout before and after a `moFromEndSpec_c` object: (its
/// tag, None at a declaration; whether another object follows it; the setting).
fn from_ends(b: &[u8], start: usize, end: usize) -> Vec<(Option<u16>, bool, bool)> {
    let mut out = Vec::new();
    let stop = b.len().min(end + 41);
    let small = |q: usize| matches!(b.get(q..q + 4), Some([0 | 1, 0, 0, 0]));
    let mut p = start + 14;
    while p + 20 <= stop {
        // (the zero bytes may go on, never start earlier: the tag's second byte isn't zero)
        if let Some(k) = b[p..p + 20].iter().rposition(|x| *x != 0) {
            p += k + 1;
            continue;
        }
        let declared = p >= FROM_END.len() && b[p - FROM_END.len()..p] == *FROM_END;
        let at = p - if declared { FROM_END.len() } else { 2 };
        let tag = (!declared).then(|| u16::from_le_bytes([b[at], b[at + 1]]));
        if at >= start + 12 && at < end && tag.is_none_or(|t| t > 0x8000 && t < 0xffff) {
            let head = &b[at - 12..at];
            let one = |x: &[u8]| x[0] == 1 && x[1..].iter().all(|v| *v == 0);
            let merged = one(&head[4..]) || one(head);
            if merged || head.iter().all(|v| *v == 0) {
                let follows = [p + 20, p + 24].into_iter().any(|q| {
                    (q == p + 20 || small(p + 20))
                        && b.get(q..q + 8).is_some_and(|x| *x == WEIGHT || *x == [0; 8])
                        && (small(q + 8) || b.get(q + 8..q + 12) == Some(&[0xff; 4]))
                        && named_object_at(b, q + 12)
                });
                out.push((tag, follows, merged));
            }
        }
        while p < b.len() && b[p] == 0 {
            p += 1;
        }
    }
    out
}

/// Whether the end spec whose tag is at `at` is the one inside a `moFromEndSpec_c` object set to
/// "Offset": the object's tag, 5, then the spec's.
fn from_offset_at(b: &[u8], at: usize) -> bool {
    at >= 6 && b.get(at - 4..at) == Some(&[5, 0, 0, 0]) && b[at - 5] & 0x80 != 0 && b.get(at + 1).is_some_and(|x| x & 0x80 != 0)
}

/// Whether a tagged or declared `moFromEndSpec_c` object in the range is set to "Offset".
fn offset_start(b: &[u8], start: usize, end: usize, usual: Option<u16>) -> bool {
    let tagged = usual.is_some_and(|tag| {
        let x = tag.to_le_bytes();
        let Some(last) = end.min(b.len()).checked_sub(8) else { return false };
        (start..=last).any(|p| b[p..p + 2] == x && from_offset_at(b, p + 6))
    });
    let Some(last) = end.min(b.len()).checked_sub(FROM_END.len() + 4) else { return tagged };
    tagged || (start..=last).any(|p| {
        b.get(p..p + FROM_END.len()) == Some(FROM_END)
            && b.get(p + FROM_END.len()..p + FROM_END.len() + 4) == Some(&[5, 0, 0, 0][..])
    })
}

/// The "From" settings other than the sketch plane in the range: each `moFromEndSpec_c` object
/// with `usual` tag or declared there, after the merge setting's layout, whose u32 is 1 or 2 and is
/// followed by a class (the reference it names).
fn starts(b: &[u8], start: usize, end: usize, usual: Option<u16>) -> Vec<(u8, bool)> {
    let one = |x: &[u8]| x[0] == 1 && x[1..].iter().all(|v| *v == 0);
    let mut out = Vec::new();
    for at in start + 12..end.min(b.len().saturating_sub(8)) {
        let after = if b[at..].starts_with(FROM_END) {
            at + FROM_END.len()
        } else if usual.is_some_and(|t| b[at..at + 2] == t.to_le_bytes()) {
            at + 2
        } else {
            continue;
        };
        let Some(&[kind @ (1 | 2), 0, 0, 0, x, y, z, _]) = b.get(after..after + 8) else { continue };
        let head = &b[at - 12..at];
        let merged = one(&head[4..]) || one(head);
        if (merged || head.iter().all(|v| *v == 0)) && (y & 0x80 != 0 && x != 0xff || [x, y, z] == [0xff, 0xff, 1]) {
            out.push((kind, merged));
        }
    }
    out
}

/// Mark the bosses that don't join the bodies they touch.
fn annotate_merges(b: &[u8], feats: &mut [Feature], offsets: &BTreeSet<usize>) {
    let found: Vec<(usize, Vec<(Option<u16>, bool, bool)>)> = feats.iter().enumerate()
        .filter(|(_, f)| matches!(f.kind.as_str(), "boss" | "cut"))
        .map(|(i, f)| (i, from_ends(b, f.offset, offsets.range(f.offset + 1..).next().copied().unwrap_or(b.len()))))
        .collect();
    let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
    for tag in found.iter().flat_map(|(_, ends)| ends).filter(|e| e.1).filter_map(|e| e.0) {
        *counts.entry(tag).or_default() += 1;
    }
    let usual = counts.iter().min_by_key(|(tag, n)| (usize::MAX - **n, **tag)).map(|(tag, _)| *tag);
    for (i, ends) in found {
        let mut said = ends.iter().rfind(|e| e.0.is_none() || e.0 == usual).map(|e| e.2);
        let end = offsets.range(feats[i].offset + 1..).next().copied().unwrap_or(b.len());
        if let Some(&(kind, merged)) = starts(b, feats[i].offset, end, usual).last() {
            feats[i].start_from = Some(kind);
            said = Some(merged);
        }
        if feats[i].start_offset_mm.is_some() {
            if offset_start(b, feats[i].offset, end, usual) {
                feats[i].start_from = Some(3);
            } else {
                feats[i].start_offset_mm = None;
            }
        }
        feats[i].own_body = feats[i].kind == "boss" && (said == Some(false) || feats[i].cls == GUSSET);
    }
}

fn f64_at(b: &[u8], p: usize) -> f64 {
    f64::from_le_bytes(b[p..p + 8].try_into().unwrap_or_default())
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn less(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}

/// Where a parameter's name marker is next, with its whole record inside the feature.
fn marker(b: &[u8], start: usize, end: usize, digit: u8) -> Option<usize> {
    let mark = [0xff, 0xfe, 0xff, 2, b'D', 0, digit, 0];
    let end = end.min(b.len());
    (start..end.saturating_sub(108)).find(|&at| b[at..at + 8] == mark)
}

/// Where a depth and its two points lie after its name marker: from 2017, up to 2016, and version 5000.
const LAYOUTS: [(usize, usize); 3] = [(30, 61), (26, 55), (22, 51)];

/// The base point and the depth vector (metres) of an extrusion's own parameter D1 or D2, the
/// first one there with that depth.
fn depth_ends(b: &[u8], start: usize, end: usize, digit: u8, depth_mm: f64) -> Option<(V3, V3)> {
    let mut from = start;
    while let Some(at) = marker(b, from, end, digit) {
        let depth = depth_mm / 1000.0;
        let (mut loose, mut named) = (None, false);
        for (value, points) in LAYOUTS {
            let off = (f64_at(b, at + value) * 1000.0 - depth_mm).abs();
            if off.is_nan() || off > 1e-6 * depth_mm.max(1.0) {
                continue;
            }
            named = true;
            let q: [f64; 6] = std::array::from_fn(|k| f64_at(b, at + points + 8 * k));
            if !q.iter().all(|c| c.is_finite() && c.abs() < 1e4) {
                continue;
            }
            let base = [q[0], q[1], q[2]];
            let v = less([q[3], q[4], q[5]], base);
            if (length(v) - depth).abs() <= 1e-6 * depth.max(1e-3) {
                return Some((base, v));
            }
            if loose.is_none() && length(v) > depth {
                loose = Some((base, v));
            }
        }
        if named {
            return loose;
        }
        from = at + 1;
    }
    None
}

/// Is the depth measured along this normal, either way?
fn along(f: &Feature, normal: V3) -> bool {
    let (Some((_, v)), Some(mm)) = (f.depth_end, f.depth_mm) else { return false };
    let depth = mm / 1000.0;
    (dot(v, normal).abs() - depth).abs() <= 1e-6 * depth.max(1e-3)
}

fn fits(f: &Feature, frame: &Frame) -> bool {
    let ([_, _, n], o) = frame;
    f.depth_end.is_some_and(|(base, _)| along(f, *n) && dot(less(base, *o), *n).abs() <= 1e-6)
}

/// How far over this frame of its sketch (mm along the normal) the file records that an extrusion
/// starts: none for one that starts on it, or whose depth runs another way. Two extrusions of one
/// shared sketch can start at different heights.
pub fn recorded_start(f: &Feature, frame: &Frame) -> Option<f64> {
    let ([_, _, n], o) = frame;
    let (base, _) = f.depth_end.filter(|_| along(f, *n))?;
    Some(dot(less(base, *o), *n)).filter(|up| up.abs() > 1e-6).map(|up| up * 1000.0)
}

/// How badly this frame of a sketch agrees with the depths its extrusions record: 0 where it does
/// with all, one for each that starts off it, and much more for each that runs another way.
pub fn depth_misfit(feats: &[Feature], sketch: &str, frame: &Frame) -> usize {
    feats
        .iter()
        .filter(|f| f.profile.as_deref() == Some(sketch) && f.depth_end.is_some())
        .map(|f| if along(f, frame.0[2]) { usize::from(!fits(f, frame)) } else { 1000 })
        .sum()
}

/// Where each feature's own bytes start. A further use of a shared sketch (`Sketch2<3>`) is written
/// inside the feature that brings it in, so it ends nothing.
fn own_offsets(feats: &[Feature]) -> std::collections::BTreeSet<usize> {
    let names: std::collections::HashSet<&str> = feats.iter().filter(|f| f.kind == "sketch").map(|f| f.name.as_str()).collect();
    let further = |f: &Feature| {
        f.kind == "sketch"
            && f.name.rsplit_once('<').is_some_and(|(base, number)| {
                names.contains(base) && number.strip_suffix('>').is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
            })
    };
    feats.iter().filter(|f| !further(f)).map(|f| f.offset).collect()
}

/// Where no plane read for the sketch agrees with the depth's base point, add those that do: the
/// ones read with the same normal moved onto the point, or else the four ways round of the model
/// axis the depth runs along, seen from either side.
fn add_recorded_planes(f: &Feature, sketch: &mut Sketch) {
    let Some((base, _)) = f.depth_end else { return };
    let mut frames: Vec<Frame> = Vec::new();
    for ((axes, o), _) in sketch.planes.iter().filter(|((axes, _), _)| along(f, axes[2])) {
        let up = dot(less(base, *o), axes[2]);
        frames.push((*axes, std::array::from_fn(|k| o[k] + axes[2][k] * up)));
    }
    if frames.is_empty() {
        let unit = |k: usize| -> V3 { std::array::from_fn(|i| f64::from(u8::from(i == k % 3))) };
        let minus = |a: V3| a.map(|c| -c + 0.0);
        let [axis] = (0..3).filter(|&k| along(f, unit(k))).collect::<Vec<_>>()[..] else { return };
        let (n, u, v) = (unit(axis), unit(axis + 1), unit(axis + 2));
        let o = n.map(|c| c * dot(base, n));
        for (x, y) in [(u, v), (v, minus(u)), (minus(u), minus(v)), (minus(v), u)] {
            frames.extend([([x, y, n], o), ([y, x, minus(n)], o)]);
        }
    }
    let mut kept: Vec<(Frame, String)> = Vec::new();
    for frame in frames {
        if !kept.iter().any(|(k, _)| *k == frame) {
            kept.push((frame, "the base point of its extrusion's depth".into()));
        }
    }
    if f.reverse_direction == Some(false) {
        let (_, v) = f.depth_end.unwrap();
        let neg = |v: V3| v.map(|x| -x + 0.0);
        let opposite: Vec<_> = kept.iter().filter(|((axes, _), _)| dot(v, axes[2]) < 0.0)
            .map(|((axes, o), how)| ((([neg(axes[0]), axes[1], neg(axes[2])]), *o), how.clone()))
            .filter(|(frame, _)| !kept.iter().any(|(k, _)| k == frame)).collect();
        kept.splice(0..0, opposite);
    }
    kept.append(&mut sketch.planes);
    sketch.planes = kept;
}

/// A copy with no depth of its own uses the original sketch's plane candidates,
/// including the placement learned from the original extrusion's depth.
fn inherit_shared_planes(feats: &mut [Feature]) {
    let explicit: std::collections::BTreeSet<_> = feats.iter().filter(|f| f.depth_end.is_some())
        .filter_map(|f| f.profile.clone()).collect();
    let planes: std::collections::BTreeMap<_, _> = feats.iter().filter_map(|f|
        Some((f.name.clone(), f.sketch.as_ref()?.planes.clone()))).collect();
    for f in feats.iter_mut().filter(|f| f.kind == "sketch") {
        let Some((base, suffix)) = f.name.rsplit_once('<') else { continue };
        if !suffix.strip_suffix('>').is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
            || explicit.contains(&f.name) { continue; }
        let Some(sk) = f.sketch.as_mut() else { continue };
        if !sk.planes.first().is_some_and(|(_, how)| how.starts_with("shared sketch: ")) { continue; }
        let Some(source) = planes.get(base) else { continue };
        let mut inherited: Vec<_> = source.iter().map(|(frame, how)|
            (*frame, format!("shared sketch: {base}'s {how}"))).collect();
        inherited.extend(sk.planes.iter().filter(|(frame, _)| !source.iter().any(|(p, _)| p == frame)).cloned());
        sk.planes = inherited;
    }
}

/// The depth of a second side: parameter D2, measured from the same point the opposite way.
fn second_side(b: &[u8], f: &Feature, end: usize) -> Option<f64> {
    let (first, u) = f.depth_end?;
    let at = marker(b, f.offset, end, b'2')?;
    for (value, _) in LAYOUTS {
        let depth = f64_at(b, at + value) * 1000.0;
        if !(depth.is_finite() && depth > 1e-6 && depth < 1e7) {
            continue;
        }
        if let Some((base, v)) = depth_ends(b, at, end, b'2', depth) {
            return (length(less(base, first)) <= 1e-6 && dot(u, v) <= -(1.0 - 1e-9) * (length(u) * length(v))).then_some(depth);
        }
    }
    None
}

fn annotate_depths(b: &[u8], feats: &mut [Feature], offsets: &std::collections::BTreeSet<usize>) {
    for i in 0..feats.len() {
        let f = &mut feats[i];
        if matches!(f.kind.as_str(), "boss" | "cut") {
            if let Some(thickness) = f.thin_mm.filter(|t| *t != 0.0) {
                let end = offsets.range(f.offset + 1..).next().copied().unwrap_or(b.len());
                f.thin_end = depth_ends(b, f.offset, end, b'5', thickness);
            }
        }
        if matches!(f.kind.as_str(), "boss" | "cut") && f.end_type == Some(5) {
            if let Some(offset) = f.depth_mm.filter(|d| *d > 0.0) {
                let end = offsets.range(f.offset + 1..).next().copied().unwrap_or(b.len());
                f.end_offset = depth_ends(b, f.offset, end, b'1', offset).map(|(_, v)| v);
            }
        }
        if !matches!(f.kind.as_str(), "boss" | "cut") || !matches!(f.end_type, None | Some(0 | 6)) {
            continue;
        }
        let Some(depth) = f.depth_mm.filter(|d| *d != 0.0) else { continue };
        let end = offsets.range(f.offset + 1..).next().copied().unwrap_or(b.len());
        let Some((mut base, v)) = depth_ends(b, f.offset, end, b'1', depth) else { continue };
        if f.mid_plane {
            // measured from one end to the other, with the plane half way
            base = std::array::from_fn(|k| base[k] + v[k] / 2.0);
        }
        f.depth_end = Some((base, v));
        if !f.mid_plane && !f.both_ways {
            if let Some(second) = second_side(b, f, end) {
                f.both_ways = true;
                f.depth_sides_mm = vec![("D1".into(), 1, depth), ("D2".into(), -1, second)];
            }
        }
        let f = Feature { depth_mm: f.depth_mm, depth_end: f.depth_end, reverse_direction: f.reverse_direction,
            profile: f.profile.clone(), ..Feature::default() };
        let sketch = feats.iter_mut().rev().filter(|s| s.kind == "sketch" && Some(&s.name) == f.profile.as_ref()).find_map(|s| s.sketch.as_mut());
        if let Some(sketch) = sketch.filter(|s| !s.planes.is_empty() && !s.planes.iter().any(|(frame, _)| fits(&f, frame))) {
            add_recorded_planes(&f, sketch);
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
            // (or how far off its sketch's plane it starts: offered to the search, which checks it)
            if let Some(d) = f.depth_mm.filter(|d| *d > 0.0) {
                f.hole.insert("from_mm".into(), serde_json::json!(d));
            }
            f.through_all = false;
            f.depth_mm = None;
        }
        // up to a surface: as where the reader finds this itself, no through all
        4 => {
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

/// The side of its sketch the file records for an extrusion made as `operation`, or None. The
/// ends of its depth settle it for the normal its sketch is placed with; the flag alone says it
/// for the file's own normal.
pub fn recorded_direction(f: &Feature, operation: Option<&str>, normal: Option<V3>) -> Option<&'static str> {
    if let (Some(n), Some((_, v)), false) = (normal, f.depth_end, f.mid_plane) {
        if along(f, n) {
            return Some(if dot(v, n) > 0.0 { "positive" } else { "negative" });
        }
    }
    let reverse = f.reverse_direction.filter(|_| !f.mid_plane)?;
    let cut = operation.map_or(f.kind == "cut", |o| o == "cut");
    Some(if reverse == cut { "positive" } else { "negative" })
}

/// One way to extrude: its direction, its span and the height of its start, where they are given.
pub type Way = (&'static str, Option<f64>, Option<f64>);

/// An extrusion's ways in the order to try them. The recorded direction comes before the others,
/// except that a symmetric choice already put first (two recorded sides, for one) stays first. A
/// start inferred from the solid built so far stands in for a sketch plane the file didn't give,
/// so it comes after those on the sketch's own plane; the `start` the file records comes before
/// them.
pub fn order_ways(f: &Feature, operation: Option<&str>, ways: &mut [Way], normal: Option<V3>, start: Option<f64>) {
    let side = recorded_direction(f, operation, normal);
    let symmetric = ways.first().is_some_and(|w| w.0 == "symmetric");
    ways.sort_by_key(|w| (side.is_some_and(|s| w.0 != s && !(symmetric && w.0 == "symmetric")), w.2 != start, w.2.is_some()));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record's end: `before` its `moFromEndSpec_c` object (declared, or with `tag`), then `next`.
    fn from_end(before: &[u8], tag: Option<u16>, next: &[u8]) -> Vec<u8> {
        let mut b = vec![7; 16];
        b.extend([vec![0; 12 - before.len().min(12)], before.to_vec()].concat());
        b.extend(tag.map_or(FROM_END.to_vec(), |t| t.to_le_bytes().to_vec()));
        b.extend([0; 20]);
        b.extend(WEIGHT);
        b.extend([0; 4]);
        b.extend(next);
        b
    }

    #[test]
    fn a_from_condition_is_read_after_the_from_end_tag() {
        let of = |tag: Option<u16>, kind: u8| {
            let mut b = vec![7; 16];
            b.extend([0; 12]);
            b.extend(tag.map_or(FROM_END.to_vec(), |t| t.to_le_bytes().to_vec()));
            b.extend([kind, 0, 0, 0, 0x18, 0x87, 0x29, 0x85]);
            b.extend([0; 16]);
            b
        };
        let (declared, later) = (of(None, 1), of(Some(0x831f), 2));
        assert_eq!(starts(&declared, 0, declared.len(), None), vec![(1, false)]);
        assert_eq!(starts(&later, 0, later.len(), Some(0x831f)), vec![(2, false)]);
        assert!(starts(&later, 0, later.len(), Some(0x8586)).is_empty());
        let plane = of(Some(0x831f), 0);
        assert!(starts(&plane, 0, plane.len(), Some(0x831f)).is_empty());
    }

    #[test]
    fn offset_start_reads_tagged_and_declared_conditions_but_not_plane_zero() {
        let mut declared = FROM_END.to_vec();
        declared.extend([5, 0, 0, 0]);
        assert!(offset_start(&declared, 0, declared.len(), None));
        assert!(offset_start(&declared, 0, declared.len(), Some(0x831f)));
        declared[FROM_END.len()] = 0;
        assert!(!offset_start(&declared, 0, declared.len(), None));

        let mut tagged = vec![0; 28];
        tagged[20..22].copy_from_slice(&0x831fu16.to_le_bytes());
        tagged[22..26].copy_from_slice(&[5, 0, 0, 0]);
        tagged[26..28].copy_from_slice(&0x8586u16.to_le_bytes());
        assert!(offset_start(&tagged, 0, tagged.len(), Some(0x831f)));
        assert!(!offset_start(&tagged, 0, tagged.len(), None));
    }

    #[test]
    fn a_boss_that_stays_its_own_body_says_so() {
        let name = [0x88, 0x82, 0x04, 0x80, 0xff, 0xfe, 0xff, 1, b'S', 0];
        let (older, newer): (&[u8], &[u8]) = (&[1, 0, 0, 0, 0, 0, 0, 0], &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        for on in [older, newer] {
            // (a tag's record counts where another object follows it; one that says it alone doesn't)
            let records = [from_end(on, None, &name), from_end(on, Some(0x8586), &name), from_end(&[0; 12], Some(0x8586), &name),
                from_end(&[0; 12], Some(0x8586), &[9; 12]), from_end(&[0; 12], Some(0x8111), &[9; 12]), from_end(&[2, 0, 0, 0, 0, 0, 0, 0], Some(0x8586), &name)];
            let mut b = Vec::new();
            let mut feats = Vec::new();
            for (i, r) in records.iter().enumerate() {
                feats.push(Feature::new("boss", &format!("B{i}"), b.len(), "moExtrusion_c"));
                b.extend(r);
            }
            feats.push(Feature::new("sketch", "S", b.len(), "moProfileFeature_c"));
            let offsets = own_offsets(&feats);
            annotate_merges(&b, &mut feats, &offsets);
            assert_eq!(feats.iter().map(|f| f.own_body).collect::<Vec<_>>(), [false, false, true, true, false, false, false]);
            feats[2].kind = "cut".into();
            annotate_merges(&b, &mut feats, &offsets);
            assert!(!feats[2].own_body);
        }
    }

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
        assert_eq!(recorded_direction(&f, None, None), None);
        f.reverse_direction = Some(false);
        assert_eq!(recorded_direction(&f, None, None), Some("negative"));
        assert_eq!(recorded_direction(&f, Some("join"), None), Some("positive"));
        f.reverse_direction = Some(true);
        assert_eq!(recorded_direction(&f, None, None), Some("positive"));
        f.mid_plane = true;
        assert_eq!(recorded_direction(&f, None, None), None);
    }

    #[test]
    fn recorded_sides_and_the_sketch_plane_come_first() {
        let ways = || vec![("positive", None, None), ("positive", None, Some(5.0)), ("negative", None, None), ("negative", None, Some(5.0)), ("symmetric", None, None)];
        let mut f = extrude("cut", 0);
        let mut w = ways();
        order_ways(&f, None, &mut w, None, None);
        assert_eq!(w, vec![("positive", None, None), ("negative", None, None), ("symmetric", None, None), ("positive", None, Some(5.0)), ("negative", None, Some(5.0))]);
        f.reverse_direction = Some(false);
        order_ways(&f, None, &mut w, None, None);
        assert_eq!(w, vec![("negative", None, None), ("negative", None, Some(5.0)), ("positive", None, None), ("symmetric", None, None), ("positive", None, Some(5.0))]);
        let mut both = vec![("symmetric", Some(20.0), None), ("positive", None, None), ("negative", None, None)];
        order_ways(&f, None, &mut both, None, None);
        assert_eq!(both, vec![("symmetric", Some(20.0), None), ("negative", None, None), ("positive", None, None)]);
    }

    fn depth(digit: u8, metres: f64, base: V3, tip: V3) -> Vec<u8> {
        let mut d = vec![0xff, 0xfe, 0xff, 2, b'D', 0, digit, 0];
        d.resize(30, 0);
        d.extend(metres.to_le_bytes());
        d.resize(61, 0);
        d.extend(base.iter().chain(&tip).flat_map(|c| c.to_le_bytes()));
        d.resize(120, 0);
        d
    }

    fn sketch(name: &str, planes: &[Frame]) -> Feature {
        let planes = planes.iter().map(|p| (*p, "read".to_string())).collect();
        Feature { kind: "sketch".into(), name: name.into(), offset: 9000, sketch: Some(Sketch { planes, ..Sketch::default() }), ..Feature::default() }
    }

    const X: V3 = [1.0, 0.0, 0.0];
    const Y: V3 = [0.0, 1.0, 0.0];
    const Z: V3 = [0.0, 0.0, 1.0];

    fn blind(b: &[u8], planes: &[Frame], mid_plane: bool) -> Vec<Feature> {
        let mut feats = vec![sketch("S", planes), Feature { profile: Some("S".into()), depth_mm: Some(20.0), mid_plane, ..extrude("boss", 0) }];
        annotate_from(b, &mut feats);
        feats
    }

    #[test]
    fn the_depth_says_the_plane_and_the_side() {
        // the second point sits to one side, as it can: only the distance along the normal counts
        let b = depth(b'1', 0.02, [0.3, 0.05, 0.1], [0.301, 0.05, 0.08]);
        let (far, near) = (([X, Y, Z], [0.0; 3]), ([X, Y, Z], [0.0, 0.0, 0.1]));
        let feats = blind(&b, &[far, near], false);
        assert!(depth_misfit(&feats, "S", &far) == 1 && depth_misfit(&feats, "S", &near) == 0);
        assert_eq!(feats[0].sketch.as_ref().unwrap().planes.len(), 2);
        assert_eq!(recorded_direction(&feats[1], None, Some(Z)), Some("negative"));
        assert_eq!(recorded_direction(&feats[1], None, Some([0.0, 0.0, -1.0])), Some("positive"));
        assert_eq!(recorded_direction(&feats[1], None, Some(X)), None);
        assert!(blind(&depth(b'1', 0.03, [0.0; 3], [0.0, 0.0, 0.03]), &[near], false)[1].depth_end.is_none());
    }

    #[test]
    fn older_files_lack_the_empty_texts_before_the_depth_and_the_ends() {
        // (four bytes before the value, or eight, and two after it)
        for early in [4, 8] {
            let old = |mut b: Vec<u8>| {
                b.drain(40..42);
                b.drain(10..10 + early);
                b.resize(120, 0);
                b
            };
            let one = old(depth(b'1', 0.02, [0.3, 0.05, 0.1], [0.3, 0.05, 0.12]));
            let (base, v) = depth_ends(&one, 0, 120, b'1', 20.0).unwrap();
            assert!(base == [0.3, 0.05, 0.1] && (v[2] - 0.02).abs() < 1e-12);
            let two = old(depth(b'2', 0.005, [0.3, 0.05, 0.1], [0.3, 0.05, 0.095]));
            assert!(blind(&[one, two].concat(), &[([X, Y, Z], [0.0; 3])], false)[1].both_ways);
        }
    }

    #[test]
    fn a_plane_the_reader_missed_is_added() {
        let b = depth(b'1', 0.02, [0.3, 0.05, 0.1], [0.3, 0.05, 0.12]);
        // read with the right normal at the wrong height: moved onto the base point
        let feats = blind(&b, &[([X, Y, Z], [0.0; 3])], false);
        let planes = &feats[0].sketch.as_ref().unwrap().planes;
        assert_eq!((planes.len(), planes[0].0), (2, ([X, Y, Z], [0.0, 0.0, 0.1])));
        // no plane read across the depth: the model axis it runs along, every way round
        let feats = blind(&b, &[([Y, Z, X], [0.0; 3])], false);
        let planes = &feats[0].sketch.as_ref().unwrap().planes;
        assert_eq!(planes.len(), 9);
        assert!(planes[..8].iter().all(|(p, _)| depth_misfit(&feats, "S", p) == 0 && p.1 == [0.0, 0.0, 0.1]));
        assert_eq!(planes[8].0, ([Y, Z, X], [0.0; 3]));
        // a mid-plane depth runs from one end to the other
        let feats = blind(&b, &[([X, Y, Z], [0.0, 0.0, 0.11])], true);
        assert_eq!(feats[0].sketch.as_ref().unwrap().planes.len(), 1);
        assert_eq!(recorded_direction(&feats[1], None, Some(Z)), None);
    }

    #[test]
    fn a_shared_sketch_written_inside_an_extrusion_ends_nothing() {
        // the second use of sketch S is written just after the head of the extrusion that brings it in
        let mut b = vec![0; 100];
        b.extend(spec(1, 0, true));
        b.extend(depth(b'1', 0.02, [0.0, 0.0, 0.3], [0.0, 0.0, 0.32]));
        let read = |name: &str| {
            let at = |name: &str, offset| Feature { kind: "sketch".into(), name: name.into(), offset, ..Feature::default() };
            let f = Feature { profile: Some(name.into()), depth_mm: Some(20.0), ..extrude("boss", 0) };
            let mut feats = vec![at("S", 900), f, at(name, 60), at("Next", b.len())];
            annotate_from(&b, &mut feats);
            feats.remove(1)
        };
        let f = read("S<2>");
        assert_eq!((f.reverse_direction, f.depth_end.unwrap().0), (Some(true), [0.0, 0.0, 0.3]));
        // a sketch of its own does end it
        assert_eq!((read("T").reverse_direction, read("T<2>").reverse_direction), (None, None));
    }

    #[test]
    fn extrusions_of_one_sketch_start_at_their_own_heights() {
        let front = ([X, Y, Z], [0.0, 0.0, 0.1]);
        let ends = [([0.0, 0.0, 0.1], [0.0, 0.0, 0.02]), ([0.0, 0.5, 0.4], [0.0, 0.0, -0.02]), ([0.0, 0.0, 0.4], [0.02, 0.0, 0.0])];
        let feats = ends.map(|end| Feature { profile: Some("S".into()), depth_mm: Some(20.0), depth_end: Some(end), ..extrude("boss", 0) });
        assert_eq!(recorded_start(&feats[0], &front), None);
        assert!((recorded_start(&feats[1], &front).unwrap() - 300.0).abs() < 1e-9);
        assert_eq!(recorded_start(&feats[2], &front), None); // another way
        assert_eq!([1, 2, 3].map(|n| depth_misfit(&feats[..n], "S", &front)), [0, 1, 1001]);
        let mut ways = vec![("positive", None, None), ("positive", None, Some(300.0)), ("positive", None, Some(5.0)), ("negative", None, None), ("negative", None, Some(300.0))];
        order_ways(&feats[1], None, &mut ways, Some(Z), Some(300.0));
        assert_eq!(ways, vec![("negative", None, Some(300.0)), ("negative", None, None), ("positive", None, Some(300.0)), ("positive", None, None), ("positive", None, Some(5.0))]);
    }

    #[test]
    fn a_second_depth_the_other_way_makes_two_sides() {
        let one = depth(b'1', 0.02, [0.0; 3], [0.0, 0.0, 0.02]);
        let sides = |two: Vec<u8>| {
            let f = blind(&[one.clone(), two].concat(), &[([X, Y, Z], [0.0; 3])], false).remove(1);
            (f.both_ways, f.depth_sides_mm.iter().map(|s| (s.1, s.2)).collect::<Vec<_>>())
        };
        assert_eq!(sides(depth(b'2', 0.005, [0.0; 3], [0.0, 0.0, -0.005])), (true, vec![(1, 20.0), (-1, 5.0)]));
        assert_eq!(sides(depth(b'2', 0.005, [0.0; 3], [0.0, 0.0, 0.005])), (false, vec![]));
        assert_eq!(sides(depth(b'2', 0.005, [0.1, 0.0, 0.0], [0.1, 0.0, -0.005])), (false, vec![]));
    }
}
