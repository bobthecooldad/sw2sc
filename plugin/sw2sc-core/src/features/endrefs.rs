//! End references that name a sketch point or a reference plane.
//! The axial span is still checked against the saved solid by the normal search.

use std::collections::HashMap;

use super::planes::{data_start, dot, plane_record, ById};
use super::{FaceRef, Feature, Frame};
use crate::archive::Record;

fn u32_at(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(p..p + 4)?.try_into().ok()?))
}

/// Read the first surface in an explicitly selected face. The following
/// surfaces describe its boundary and must not be mistaken for the pick.
/// A reused wrapper is accepted only when its payload matches the structure of
/// a declared single-face wrapper in this stream.
pub fn read_end_face(
    b: &[u8],
    records: &[Record],
    k: usize,
    end: usize,
    features: &[Feature],
) -> Option<FaceRef> {
    let start = (k + 1..records.len()).find(|&i| {
        records[i].offset < end && records[i].cls == "moEndSpec_c"
    })?;
    let limit = (start + 1..records.len())
        .find(|&i| records[i].offset >= end || matches!(records[i].cls.as_str(), "moEndSpec_c" | "moFromEndSpec_c"))
        .unwrap_or(records.len());
    let inside = &records[start + 1..limit];
    let face_index = inside.iter().position(|r| r.cls == "moFaceRef_c")?;
    let face = &inside[face_index];

    let declared = records.iter().find(|r| r.cls == "moSingleFaceRef_w")?;
    let p = data_start(b, declared);
    let signature = b.get(p..p + 6)?;
    let wrapper = inside[..face_index].iter().find_map(|r| {
        let p = if r.cls == "moSingleFaceRef_w" {
            data_start(b, r)
        } else if r.cls.starts_with("pre") {
            r.offset.checked_sub(2)?
        } else {
            return None;
        };
        let id = u32_at(b, p + 11)?;
        (p + 72 == face.offset
            && b.get(p..p + 6) == Some(signature)
            && b.get(p + 4..p + 6) == Some(&[2, 0])
            && b.get(p + 6..p + 11) == Some(&[0; 5])
            && id != 0 && u32_at(b, p + 15) == Some(id))
            .then_some(p)
    })?;
    let _ = wrapper;
    let rep = inside.get(face_index + 1)?;
    let side = match rep.cls.as_str() {
        "moFromSktEntSurfIdRep_c" | "moFromSktEnt3IntSurfIdRep_c" => true,
        "moEndFaceSurfIdRep_c" | "moEndFace3IntSurfIdRep_c" => false,
        _ => return None,
    };
    let fr = inside.get(face_index + 2)?;
    if fr.cls != "moFR_c" || fr.offset != data_start(b, rep) + 2 {
        return None;
    }
    let p = data_start(b, fr);
    if b.get(p..p + 2) != Some(&[0x27, 0x01]) {
        return None;
    }
    let fid = u32_at(b, p + 2)?;
    let v = u32_at(b, p + 10)?;
    let tail = u32_at(b, p + 14)?;
    if fid == 0 || fid >= 65536 || v >= 65536
        || (!side && (v > 1 || !(tail < 16 || tail == 100_000)))
        || features.iter().filter(|f| f.fid == fid && matches!(f.kind.as_str(), "boss" | "cut")).count() != 1
    {
        return None;
    }
    Some(FaceRef { side, fid, v })
}

pub fn read_end_reference(
    b: &[u8],
    records: &[Record],
    k: usize,
    end: usize,
    by_id: &ById,
) -> (Option<Frame>, Option<(u32, u32)>) {
    let Some(start) = (k + 1..records.len())
        .find(|&i| records[i].offset < end && records[i].cls == "moEndSpec_c")
    else {
        return (None, None);
    };
    let inside: Vec<&Record> = records[start + 1..]
        .iter()
        .take_while(|r| r.offset < end && r.cls != "moEndSpec_c" && r.cls != "moFromEndSpec_c")
        .collect();
    for (i, r) in inside.iter().enumerate() {
        if r.cls == "moPlaneRef_w" {
            if let Some(p) = inside.get(i + 1).filter(|p| p.cls == "moCompRefPlane_c") {
                if let Some((id, _)) = plane_record(b, p.offset, p.new_class) {
                    if let Some(frame) = by_id.get(&id) {
                        return (Some(*frame), None);
                    }
                }
            }
        }
        if r.cls == "moPointRef_w" {
            let Some(comp) = inside
                .get(i + 1)
                .filter(|r| r.cls == "moCompSketchEntHandle_c")
            else {
                continue;
            };
            let Some(point) = inside
                .iter()
                .skip(i + 2)
                .take(3)
                .find(|r| r.cls == "sgPointHandle")
            else {
                continue;
            };
            let (p, q) = (data_start(b, comp), data_start(b, point));
            if b.get(p + 2..p + 4) != Some(&[2, 0])
                || b.get(q..q + 6) != Some(&[0, 0, 255, 255, 255, 255])
            {
                continue;
            }
            if let (Some(sid), Some(pid), Some(repeated)) =
                (u32_at(b, p + 81), u32_at(b, q + 10), u32_at(b, q + 14))
            {
                if sid > 0 && sid < 65536 && pid < 65536 && pid == repeated {
                    return (None, Some((sid, pid)));
                }
            }
        }
    }
    (None, None)
}

/// Where the points an extrusion ends at lie in the model (metres), from its end spec: one for one
/// direction, two (the first direction's, then the second's) where both end at a point. Empty
/// where they aren't read whole. Needs none of the class numbers after the end spec.
///
/// A named point is its sketch's feature id, a stamp, the handle's class tag, a u16, `FF`×4, `00`×4,
/// then the point's id and a 1. Its place in the model follows.
pub fn read_end_points(b: &[u8], records: &[Record], k: usize, end: usize, sketches: &std::collections::HashSet<u32>) -> Vec<[f64; 3]> {
    let Some(i) = (k + 1..records.len()).find(|&i| records[i].offset < end && records[i].cls == "moEndSpec_c") else {
        return vec![];
    };
    let s = data_start(b, &records[i]);
    let limit = records[i + 1..].iter().find(|r| r.cls == "moEndSpec_c" || r.cls == "moFromEndSpec_c").map_or(end, |r| r.offset).min(end).min(b.len());
    if s + 24 > limit {
        return vec![];
    }
    let b = &b[..limit];
    let one_way = u16::from_le_bytes([b[s + 2], b[s + 3]]);
    if u32_at(b, s + 16) != Some(3) || one_way > 1 || one_way == 0 && u32_at(b, s + 20) != Some(3) {
        return vec![];
    }
    let mut points = Vec::new();
    let mut at = s + 24;
    while at + 32 <= limit {
        let named = b[at + 12..at + 20] == [255, 255, 255, 255, 0, 0, 0, 0] && b[at + 24..at + 32] == [1, 0, 0, 0, 0, 0, 0, 0];
        if !named {
            at += 1;
            continue;
        }
        if u32_at(b, at).is_some_and(|id| sketches.contains(&id)) && b[at + 9] & 0x80 != 0 {
            // (files of older versions have 12 bytes less before the place)
            let place = |p: usize| -> Option<[f64; 3]> {
                let mut v = [0.0; 3];
                for (n, x) in v.iter_mut().enumerate() {
                    *x = f64::from_le_bytes(b.get(p + 8 * n..p + 8 * n + 8)?.try_into().ok()?);
                }
                v.iter().all(|x| *x == 0.0 || (1e-30..1e3).contains(&x.abs())).then_some(v)
            };
            match (place(at + 72), place(at + 84)) {
                (Some(p), None) | (None, Some(p)) => points.push(p),
                _ => return vec![],
            }
        }
        at += 32;
    }
    if points.len() == if one_way == 1 { 1 } else { 2 } { points } else { vec![] }
}

/// An extrusion that ends at a point each way, on opposite sides of its sketch, is one of two
/// depths. One that ends at a single point keeps it for `target_spans`.
pub fn settle_end_points(feats: &mut [Feature]) {
    for n in 0..feats.len() {
        let f = &feats[n];
        if f.end_type != Some(3) || f.end_points.len() != 2 {
            continue;
        }
        let Some(sk) = feats.iter().find(|x| Some(&x.name) == f.profile.as_ref() && x.sketch.is_some()).and_then(|x| x.sketch.as_ref()) else { continue };
        let sides = sk.planes.iter().find_map(|((axes, origin), ..)| {
            let [one, two] = [0, 1].map(|i| dot(&std::array::from_fn(|k| f.end_points[i][k] - origin[k]), &axes[2]) * 1000.0);
            (one.abs().min(two.abs()) > 1e-6 && (one > 0.0) != (two > 0.0)).then_some((one, two))
        });
        if let Some((one, two)) = sides {
            let side = |x: f64| if x > 0.0 { 1 } else { -1 };
            let f = &mut feats[n];
            (f.end_type, f.both_ways, f.depth_mm) = (Some(0), true, Some(one.abs()));
            f.depth_sides_mm = vec![("D1".into(), side(one), one.abs()), ("D2".into(), side(two), two.abs())];
        }
    }
}

fn frame(f: &Feature, choices: &HashMap<String, usize>) -> Option<Frame> {
    let sk = f.sketch.as_ref()?;
    let i = choices
        .get(&f.name)
        .copied()
        .unwrap_or(0)
        .min(sk.planes.len().checked_sub(1)?);
    Some(sk.planes[i].0)
}

/// Candidate lengths to parallel faces for an up-to-next extrusion.
/// A face can lie outside the swept profile, so the caller verifies the solid.
pub fn next_spans(
    f: &Feature,
    feats: &[Feature],
    choices: &HashMap<String, usize>,
    faces: &[serde_json::Value],
) -> Vec<(&'static str, f64)> {
    if f.end_type != Some(2) {
        return Vec::new();
    }
    let Some(profile) = feats.iter().find(|x| Some(&x.name) == f.profile.as_ref()) else {
        return Vec::new();
    };
    let Some(([_, _, normal], origin)) = frame(profile, choices) else {
        return Vec::new();
    };
    let vector = |v: &serde_json::Value| -> Option<[f64; 3]> {
        Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?])
    };
    let mut out: Vec<(&str, f64)> = Vec::new();
    for face in faces {
        let (Some(n), Some(p)) = (vector(&face["plane_normal"]), vector(&face["point"])) else {
            continue;
        };
        let norm = dot(&n, &n).sqrt();
        if norm < 1e-12 || (dot(&n, &normal).abs() / norm - 1.0).abs() > 1e-8 {
            continue;
        }
        let signed = dot(&std::array::from_fn(|k| p[k] - origin[k] * 1000.0), &normal);
        if !signed.is_finite() || signed.abs() < 1e-6 {
            continue;
        }
        let direction = if signed > 0.0 { "positive" } else { "negative" };
        let span = signed.abs();
        if !out
            .iter()
            .any(|(d, v)| *d == direction && (v - span).abs() < 1e-6)
        {
            out.push((direction, span));
        }
    }
    out.sort_by(|a, b| a.1.total_cmp(&b.1));
    out
}

/// Distinct analytic curved-face picks for an explicit surface or offset end.
/// The normal rebuild comparison verifies each candidate against the reference.
pub fn curved_face_points(f: &Feature, faces: &[serde_json::Value]) -> Vec<serde_json::Value> {
    if !matches!(f.end_type, Some(4 | 5)) {
        return Vec::new();
    }
    let mut points = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for face in faces {
        if !matches!(face["surface_type"].as_str(), Some("cylinder" | "cone" | "sphere" | "torus")) {
            continue;
        }
        let Some(p) = face["point"].as_array().filter(|p| p.len() == 3) else { continue; };
        let Some(values) = p.iter().map(|x| x.as_f64().filter(|v| v.is_finite())).collect::<Option<Vec<_>>>() else { continue; };
        let key: Vec<u64> = values.iter().map(|v| {
            let rounded = (v * 1e9).round();
            if rounded == 0.0 { 0 } else { rounded.to_bits() }
        }).collect();
        if !seen.insert(key) { continue; }
        points.push(face["point"].clone());
        if points.len() == 8 { break; }
    }
    points
}

/// Positive lengths along either direction of the selected sketch normal.
pub fn target_spans(
    f: &Feature,
    feats: &[Feature],
    choices: &HashMap<String, usize>,
) -> Vec<(&'static str, f64)> {
    if !matches!(f.end_type, Some(3..=5)) {
        return Vec::new();
    }
    let Some(profile) = feats.iter().find(|x| Some(&x.name) == f.profile.as_ref()) else {
        return Vec::new();
    };
    let Some(([_, _, normal], origin)) = frame(profile, choices) else {
        return Vec::new();
    };
    let mut targets = Vec::new();
    if let Some((sid, pid)) = f.end_point {
        if let Some(source) = feats.iter().find(|x| x.fid == sid && x.sketch.is_some()) {
            if let (Some(([sx, sy, _], so)), Some(&(x, y))) = (
                frame(source, choices),
                source.sketch.as_ref().and_then(|s| s.points.get(&pid)),
            ) {
                targets.push(std::array::from_fn(|k| so[k] + x * sx[k] + y * sy[k]));
            }
        }
    }
    if let (Some(3), [p]) = (f.end_type, f.end_points.as_slice()) {
        targets.push(*p);
    }
    if let Some(([px, py, pn], t)) = f.end_plane {
        if (dot(&pn, &normal).abs() - 1.0).abs() < 1e-8 {
            // Some plane records store translation in the plane frame.
            // Try both interpretations and let the solid comparison decide.
            targets.push(t);
            targets.push(std::array::from_fn(|k| {
                t[0] * px[k] + t[1] * py[k] + t[2] * pn[k]
            }));
        }
    }
    let mut out: Vec<(&str, f64)> = Vec::new();
    for target in targets {
        let signed = dot(&std::array::from_fn(|k| target[k] - origin[k]), &normal) * 1000.0;
        if !signed.is_finite() || signed.abs() < 1e-6 {
            continue;
        }
        let direction = if signed > 0.0 { "positive" } else { "negative" };
        let offsets = if f.end_type == Some(5) {
            vec![-f.depth_mm.unwrap_or(0.0), f.depth_mm.unwrap_or(0.0)]
        } else {
            vec![0.0]
        };
        for offset in offsets {
            let span = signed.abs() + offset;
            if span > 1e-6
                && !out
                    .iter()
                    .any(|(d, v)| *d == direction && (v - span).abs() < 1e-6)
            {
                out.push((direction, span));
            }
        }
    }
    out
}
