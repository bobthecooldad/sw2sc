//! Planes: where a sketch or feature sits (port of the plane readers in `sw2sc/features.py`).

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::bytes::Regex;

use super::{f64s, find_in, u16_at, u32_at, Frame, V3, FRONT, STANDARD_PLANES};
use crate::archive::Record;

/// Where a record's data starts (past its tag, or its new-class header).
pub fn data_start(b: &[u8], r: &Record) -> usize {
    data_start_at(b, r.offset, r.new_class)
}

pub fn data_start_at(b: &[u8], off: usize, new_class: bool) -> usize {
    off + if new_class { 6 + u16_at(b, off + 4) as usize } else { 2 }
}

/// The name of a feature record: its node tag, then `FF FE FF`, u8 length, UTF-16.
pub fn name(b: &[u8], r: &Record) -> Option<String> {
    // (an external reference's record holds the file it refers to where a feature holds its
    // name: a path is never a feature's name)
    written_name(b, r).filter(|n| !n.contains(['\\', '/']))
}

/// The name of a feature record, which may hold a slash where KeyWords lists a feature by exactly
/// that name (a fractional-inch hole, `1/4 (0.25) Diameter Hole1`).
pub fn listed_name(b: &[u8], r: &Record, listed: &std::collections::HashSet<String>) -> Option<String> {
    name(b, r).or_else(|| written_name(b, r).filter(|n| listed.contains(n)))
}

fn written_name(b: &[u8], r: &Record) -> Option<String> {
    let s = data_start(b, r);
    // (the node tag's high byte is 0x81 and up where class numbers run past 255)
    if b.get(s + 1).map_or(true, |x| x & 0x80 == 0) || b.get(s + 2..s + 5) != Some(&[0xff, 0xfe, 0xff][..]) {
        return None;
    }
    let n = *b.get(s + 5)? as usize;
    if n == 0 {
        return None;
    }
    Some(utf16(&b[(s + 6).min(b.len())..(s + 6 + 2 * n).min(b.len())]))
}

pub fn utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units)
}

fn unitish(v: &[f64]) -> bool {
    v.iter().all(|x| x.abs() <= 1.0000001)
}

/// Offsets of 9 doubles forming 3 orthonormal axes (a rotation), from `start` up to `end`.
pub fn triads(b: &[u8], start: usize, end: usize) -> impl Iterator<Item = usize> + '_ {
    let stop = end.min(b.len().saturating_sub(96));
    (start..stop.max(start)).filter(move |&i| {
        let v: [f64; 9] = f64s(b, i);
        if !unitish(&v) {
            return false;
        }
        let r = [[v[0], v[1], v[2]], [v[3], v[4], v[5]], [v[6], v[7], v[8]]];
        r.iter().all(|a| (a.iter().map(|c| c * c).sum::<f64>() - 1.0).abs() < 1e-9)
            && [(0, 1), (0, 2), (1, 2)].iter().all(|&(a, c)| dot(&r[a], &r[c]).abs() < 1e-9)
    })
}

pub fn dot(a: &V3, b: &V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: &V3, b: &V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Prefer a named plane when its axes and inverse translation confirm the reference.
/// Retain the recorded translation as a candidate when the named plane confirms the inverse.
fn referenced_rotation_frame(raw: Frame, pid: u32, by_id: &ById) -> Got {
    let Some(named) = by_id.get(&pid).filter(|_| pid != u32::MAX) else { return Got::One(raw) };
    let distance = |a: &V3, b: &V3| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt();
    let tol = 1e-9 * named.1.iter().map(|v| v.abs()).fold(1.0_f64, f64::max);
    let same_axes = (0..3).all(|i| distance(&raw.0[i], &named.0[i]) <= 1e-9);
    let inverse = raw.0.map(|row| -dot(&row, &raw.1));
    if same_axes && distance(&raw.1, &named.1) > tol && distance(&inverse, &named.1) <= tol {
        Got::Many(vec![*named, raw])
    } else {
        Got::One(raw)
    }
}

/// The rotation and translation of 12 doubles at `t`.
pub fn frame_at(b: &[u8], t: usize) -> Frame {
    let v: [f64; 12] = f64s(b, t);
    ([[v[0], v[1], v[2]], [v[3], v[4], v[5]], [v[6], v[7], v[8]]], [v[9], v[10], v[11]])
}

/// (plane feature id, offset after it) of a moCompRefPlane_c object: tag, `02 00`, 41 zero bytes,
/// [16 x FF, zeros, (2018+) a version stamp], u32 id.
pub fn plane_record(b: &[u8], off: usize, is_new: bool) -> Option<(u32, usize)> {
    if off.checked_add(if is_new { 6 } else { 2 })? > b.len() {
        return None;
    }
    let mut i = data_start_at(b, off, is_new);
    // the sub-record's class tag: any class number (high bit set; numbers past 255 give 0x81…)
    if i + 4 > b.len() || b[i + 1] & 0x80 == 0 || b[i + 2..i + 4] != [0x02, 0x00] {
        return None;
    }
    i += 4;
    let z = i;
    while i < b.len() && b[i] == 0 {
        i += 1;
    }
    // some files set a flag byte (01) inside the zero run, ahead of the FF block
    if i < b.len() && b[i] == 1 {
        let mut j = i + 1;
        while j < b.len() && b[j] == 0 {
            j += 1;
        }
        if j - z >= 40 && b.get(j..j + 16) == Some(&[0xff; 16][..]) {
            i = j;
        } else if j - z >= 40 && b.get(j..j + 4) == Some(&[0xff; 4][..]) {
            // no FF block: the id -1 straight after the zero run, a sketch on a face
            return Some((0xFFFF_FFFF, j + 4));
        }
    }
    if i - z < 40 {
        return None;
    }
    if b.get(i..i + 16) == Some(&[0xff; 16][..]) {
        i += 16;
        while i < b.len() && b[i] == 0 {
            i += 1;
        }
        if b.get(i..i + 4) == Some(&[0xff; 4][..]) {
            return Some((0xFFFF_FFFF, i + 4));
        }
        if i + 4 > b.len() {
            return None;
        }
        let mut v = u32_at(b, i);
        if (7000..=40000).contains(&v) && v % 1000 == 0 {
            // version stamp
            i += 4;
            if i + 4 > b.len() {
                return None;
            }
            v = u32_at(b, i);
        }
        return Some((v, i + 4));
    }
    (i + 4 <= b.len()).then(|| (u32_at(b, i), i + 4))
}

pub type ById = HashMap<u32, Frame>;
pub type ByOff = std::collections::BTreeMap<usize, Frame>;

/// Feature id -> frame of every named plane, and offset -> the same for every plane object (also
/// unnamed ones). A plane square to the model stores no frame.
/// The absolute plane stores its model-space origin and normal, followed by
/// a flag and an inverse rigid transform. Its translation is not the origin.
/// Accept the origin only when the two representations agree.
fn absolute_plane_origin(b: &[u8], recs: &[Record], k: usize, t: usize) -> Option<V3> {
    let s = t.checked_sub(49)?;
    if t.checked_add(96)? > b.len() {
        return None;
    }
    for r in recs.iter().skip(k + 1) {
        if r.offset > s {
            break;
        }
        if r.cls.starts_with("pre") {
            continue;
        }
        if r.cls != "moAbsoluteRefPlnData_c" || data_start(b, r) != s {
            return None;
        }
        let v: [f64; 6] = f64s(b, s);
        let w: [f64; 12] = f64s(b, t);
        let origin = [v[0], v[1], v[2]];
        let normal = [v[3], v[4], v[5]];
        let axes = [[w[0], w[1], w[2]], [w[3], w[4], w[5]], [w[6], w[7], w[8]]];
        let translation = [w[9], w[10], w[11]];
        if !matches!(b[s + 48], 0 | 1)
            || !v.iter().chain(w.iter()).all(|x| x.is_finite() && x.abs() < 100.0)
            || (dot(&normal, &normal) - 1.0).abs() > 1e-9
            || (dot(&axes[2], &normal).abs() - 1.0).abs() > 1e-9
            || axes.iter().any(|a| (dot(a, a) - 1.0).abs() > 1e-9)
            || [(0, 1), (0, 2), (1, 2)].iter().any(|&(i, j)| dot(&axes[i], &axes[j]).abs() > 1e-9)
        {
            return None;
        }
        let inverse = axes.map(|a| -dot(&a, &origin));
        let inverse_transposed = [0, 1, 2].map(|i| -(0..3).map(|j| axes[j][i] * origin[j]).sum::<f64>());
        let distance = |a: V3, c: V3| (0..3).map(|i| (a[i] - c[i]).powi(2)).sum::<f64>().sqrt();
        let tol = 1e-9 * origin.iter().fold(1.0_f64, |m, x| m.max(x.abs()));
        if distance(translation, inverse).min(distance(translation, inverse_transposed)) > tol {
            return None;
        }
        return Some(origin);
    }
    None
}

pub fn plane_frames(b: &[u8], recs: &[Record]) -> (ById, ByOff) {
    let (mut by_id, mut by_off) = (ById::new(), ByOff::new());
    for (k, r) in recs.iter().enumerate() {
        if r.cls != "moRefPlane_c" {
            continue;
        }
        let s = data_start(b, r);
        let Some(i) = find_in(b, &[0xff, 0xfe, 0xff], s, s + 40) else { continue };
        let end = i + 4 + 2 * *b.get(i + 3).unwrap_or(&0) as usize;
        let ft = match triads(b, end, end + 700).next() {
            Some(t) => {
                let (axes, translation) = frame_at(b, t);
                (axes, absolute_plane_origin(b, recs, k, t).unwrap_or(translation))
            }
            None => (FRONT, square_plane_origin(b, recs, r.offset).unwrap_or([0.0; 3])),
        };
        by_off.insert(r.offset, ft);
        if let Some(tail) = b.get(end..end + 10) {
            if tail[..7] == [0u8; 7] && (tail[7] == 0x40 || tail[7] == 0xC0) {
                by_id.insert(u16_at(tail, 8) as u32, ft);
            }
        }
    }
    // Old streams can lose the class number for a plane. Its named record still
    // carries the seven-zero tail, flag and feature id. Keep numbered records first.
    let tag = [0xff, 0xfe, 0xff];
    let mut at = find_in(b, &tag, 0, b.len());
    while let Some(i) = at {
        if i + 4 > b.len() { break; }
        let tail = i + 4 + 2 * b[i + 3] as usize;
        if tail - i <= 80 {
            if let Some(bytes) = b.get(tail..tail + 10) {
                if bytes[..7] == [0; 7] && matches!(bytes[7], 0x40 | 0xc0) {
                    let id = u16_at(bytes, 8) as u32;
                    by_id.entry(id).or_insert_with(|| {
                        triads(b, tail, tail + 700).next().map_or((FRONT, [0.0; 3]), |t| frame_at(b, t))
                    });
                }
            }
        }
        at = find_in(b, &tag, i + 3, b.len());
    }
    if by_id.is_empty() {
        by_id = standard_planes_by_name(b);
    }
    (by_id, by_off)
}

/// Where no plane object is numbered (the stream's numbering drifts): the three standard planes
/// by their named records alone (`FF FE FF` name, 7 zero bytes, flag 0x40/0xC0, u16 id), three in
/// a row with consecutive ids (the lowest such), as Front, Top and Right.
pub fn standard_planes_by_name(b: &[u8]) -> ById {
    const TAG: [u8; 3] = [0xff, 0xfe, 0xff];
    let mut trios: Vec<[u32; 3]> = Vec::new();
    let mut i = find_in(b, &TAG, 0, b.len());
    while let Some(i0) = i {
        if i0 + 4 >= b.len() {
            break;
        }
        let mut ids = Vec::new();
        let mut j = Some(i0);
        for _ in 0..3 {
            let Some(jj) = j else { break };
            if b.get(jj + 3).copied().unwrap_or(0) == 0 {
                break;
            }
            let e = jj + 4 + 2 * b[jj + 3] as usize;
            let Some(tail) = b.get(e..e + 10) else { break };
            if tail[..7] != [0u8; 7] || !(tail[7] == 0x40 || tail[7] == 0xC0) {
                break;
            }
            ids.push(u16_at(tail, 8) as u32);
            let mut n = find_in(b, &TAG, e, e + 700);
            while let Some(k) = n {
                if b.get(k + 3).copied().unwrap_or(0) != 0 {
                    break;
                }
                n = find_in(b, &TAG, k + 4, e + 700); // (empty strings in between)
            }
            j = n;
        }
        if ids.len() == 3 && ids[1] == ids[0] + 1 && ids[2] == ids[0] + 2 {
            trios.push([ids[0], ids[1], ids[2]]);
        }
        i = find_in(b, &TAG, i0 + 3, b.len());
    }
    let Some(ids) = trios.into_iter().min() else { return ById::new() };
    ids.iter().zip(STANDARD_PLANES).map(|(&p, fr)| (p, (fr, [0.0; 3]))).collect()
}

/// Where a plane square to the model that stores no rotation lies: an offset plane parallel to
/// Front keeps its place in the face data written inside its record (origin, then the normal along
/// z), before the next plane reference. None when there is no such record or it isn't parallel.
fn square_plane_origin(b: &[u8], recs: &[Record], off: usize) -> Option<V3> {
    let r = recs
        .iter()
        .skip_while(|x| x.offset <= off)
        .take_while(|x| x.offset < off + 1500 && (x.cls.starts_with("pre") || x.cls == "moFaceRefPlnData_c"))
        .find(|x| x.cls == "moFaceRefPlnData_c");
    let Some(r) = r else { return square_plane_by_shape(b, recs, off) };
    let v: [f64; 6] = f64s(b, data_start(b, r));
    let (origin, n) = ([v[0], v[1], v[2]], [v[3], v[4], v[5]]);
    let parallel = n[0].abs() < 1e-9 && n[1].abs() < 1e-9 && (n[2].abs() - 1.0).abs() < 1e-9;
    (parallel && origin.iter().all(|c| c.is_finite() && c.abs() < 100.0) && origin[2] != 0.0).then_some([0.0, 0.0, origin[2]])
}

/// `square_plane_origin` by the shape of that data, where the numbering drifts and its class isn't
/// named: a place off the plane z = 0, then the normal exactly along z, before the next plane.
fn square_plane_by_shape(b: &[u8], recs: &[Record], off: usize) -> Option<V3> {
    let next = recs.iter().find(|x| x.offset > off && (x.cls == "moCompRefPlane_c" || x.cls == "moRefPlane_c")).map_or(b.len(), |x| x.offset);
    let stop = (off + 600).min(next).min(b.len()).checked_sub(48)?;
    (off..=stop).find_map(|k| {
        let v: [f64; 6] = f64s(b, k);
        let place = |c: f64| c == 0.0 || (1e-6..100.0).contains(&c.abs());
        (v[3] == 0.0 && v[4] == 0.0 && v[5].abs() == 1.0 && v[2] != 0.0 && v[..3].iter().all(|c| place(*c))).then_some([0.0, 0.0, v[2]])
    })
}

/// The transforms a sketch keeps between `from` and `to`, as frames in the order stored. A
/// transform is a rotation by rows, a translation t and a scale of 1; the rotation's columns are
/// the sketch's axes, and a sketch point q lies at R (q - t) (seen: a hole on a face, its sketch's
/// origin 2.7 mm along the face from the model's).
pub(crate) fn sketch_transforms(b: &[u8], from: usize, to: usize) -> Vec<Frame> {
    let mut out: Vec<Frame> = Vec::new();
    for s in from..to.min(b.len()).saturating_sub(103) {
        if b[s + 96..s + 104] != 1.0_f64.to_le_bytes() {
            continue;
        }
        let w: [f64; 13] = f64s(b, s);
        if !w.iter().all(|c| c.is_finite() && c.abs() < 100.0) {
            continue;
        }
        let axes: [V3; 3] = [[w[0], w[3], w[6]], [w[1], w[4], w[7]], [w[2], w[5], w[8]]];
        if axes.iter().any(|a| (dot(a, a) - 1.0).abs() > 1e-9)
            || [(0, 1), (0, 2), (1, 2)].iter().any(|&(i, j)| dot(&axes[i], &axes[j]).abs() > 1e-9)
            || (dot(&cross(&axes[0], &axes[1]), &axes[2]) - 1.0).abs() > 1e-9
        {
            continue;
        }
        let origin = [0, 1, 2].map(|k| 0.0 - (w[9] * axes[0][k] + w[10] * axes[1][k] + w[11] * axes[2][k]));
        out.push((axes, origin));
    }
    out
}

/// One stored transform ending at `end`, and where it starts: a byte that says whether it turns, the
/// rotation by rows if so, a translation in metres and a scale of 1.
fn stored_transform(b: &[u8], end: usize) -> Option<(usize, Frame)> {
    if end > b.len() || b.get(end.checked_sub(8)?..end)? != 1.0_f64.to_le_bytes() {
        return None;
    }
    let t: V3 = f64s(b, end.checked_sub(32)?);
    if !t.iter().all(|c| c.is_finite() && c.abs() < 100.0) {
        return None;
    }
    if let Some(start) = end.checked_sub(105).filter(|&s| b[s] == 1) {
        let w: [f64; 9] = f64s(b, start + 1);
        let axes: [V3; 3] = [[w[0], w[3], w[6]], [w[1], w[4], w[7]], [w[2], w[5], w[8]]];
        let square = [(0, 1), (0, 2), (1, 2)].iter().all(|&(i, j)| dot(&axes[i], &axes[j]).abs() < 1e-9);
        if square && axes.iter().all(|a| (dot(a, a) - 1.0).abs() < 1e-9) && (dot(&cross(&axes[0], &axes[1]), &axes[2]) - 1.0).abs() < 1e-9 {
            return Some((start, (axes, t)));
        }
    }
    let start = end.checked_sub(33)?;
    (b[start] == 0).then_some((start, ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], t)))
}

/// The sketch's own place in the model, from the transforms that close its record between `from` and
/// `to`: either one and the bytes 0 0 0, or one, the bytes 0 1 0, a second and a 0; then a number
/// from 2 to 4 and a small negative one. The first takes the model to the plane the sketch is on,
/// the second turns and moves the sketch in that plane, so both together say where its axes are.
pub(crate) fn own_transform(b: &[u8], from: usize, to: usize) -> Option<Frame> {
    let closes = |p: usize| b.get(p..p + 11).is_some_and(|x| {
        (2..=4).contains(&x[0]) && x[1..4] == [0; 3] && x[4] >= 0xF0 && x[5..8] == [0xFF; 3] && x[8..] == [0; 3]
    });
    (from..to.min(b.len())).rev().filter(|&p| closes(p)).find_map(|p| {
        let (r, t) = match p.checked_sub(3).filter(|&q| b[q..p] == [0; 3]).and_then(|q| stored_transform(b, q)) {
            Some((_, only)) => only,
            None => {
                let (start, (r2, t2)) = p.checked_sub(1).filter(|&q| b[q] == 0).and_then(|q| stored_transform(b, q))?;
                let first = start.checked_sub(3).filter(|&q| b[q..start] == [0, 1, 0])?;
                let (_, (r1, t1)) = stored_transform(b, first)?;
                let along = |a: &V3| [0, 1, 2].map(|k| a[0] * r1[0][k] + a[1] * r1[1][k] + a[2] * r1[2][k]);
                ([along(&r2[0]), along(&r2[1]), along(&r2[2])], [0, 1, 2].map(|i| dot(&r2[i], &t1) + t2[i]))
            }
        };
        // (0.0 - x, so that no coordinate is a negative zero)
        Some((r, [0, 1, 2].map(|k| 0.0 - (t[0] * r[0][k] + t[1] * r[1][k] + t[2] * r[2][k]))))
    })
}

/// A face-plane record's data at s0: origin, the face's normal, a flag byte, then the sketch's
/// x, y and z axes. The sketch faces out of the face: its normal is the face's, y = normal x x.
/// The full face record stores the rotation by columns and the translation in
/// the inverse frame. The face normal and translation independently confirm it.
fn recorded_face_frame(b: &[u8], s: usize) -> Option<Frame> {
    if s.checked_add(145)? > b.len() || !matches!(b[s + 48], 0 | 1) {
        return None;
    }
    let v: [f64; 6] = f64s(b, s);
    let w: [f64; 12] = f64s(b, s + 49);
    if !v.iter().chain(w.iter()).all(|c| c.is_finite() && c.abs() < 100.0) {
        return None;
    }
    let origin = [v[0], v[1], v[2]];
    let normal = [v[3], v[4], v[5]];
    let axes = [[w[0], w[3], w[6]], [w[1], w[4], w[7]], [w[2], w[5], w[8]]];
    let translation = [w[9], w[10], w[11]];
    let distance = |a: V3, c: V3| (0..3).map(|i| (a[i] - c[i]).powi(2)).sum::<f64>().sqrt();
    if axes.iter().any(|a| (dot(a, a) - 1.0).abs() > 1e-9)
        || [(0, 1), (0, 2), (1, 2)].iter().any(|&(i, j)| dot(&axes[i], &axes[j]).abs() > 1e-9)
        || (dot(&cross(&axes[0], &axes[1]), &axes[2]) - 1.0).abs() > 1e-9
        || distance(axes[2], normal) > 1e-9
    {
        return None;
    }
    let expected = axes.map(|a| -dot(&a, &origin));
    let error = distance(expected, translation);
    let tol = 1e-9 * origin.iter().fold(1.0_f64, |m, c| m.max(c.abs()));
    (error <= tol).then_some((axes, origin))
}

pub fn face_frame_at(b: &[u8], s0: usize) -> Option<Got> {
    let old = face_frame_candidates_at(b, s0);
    let Some(frame) = recorded_face_frame(b, s0) else { return old };
    let candidates = match old {
        Some(Got::One(f)) => vec![f],
        Some(Got::Many(fs)) => fs,
        None => Vec::new(),
    };
    let same = |a: &Frame, c: &Frame| {
        (0..3).all(|i| (0..3).all(|j| (a.0[i][j] - c.0[i][j]).abs() < 1e-9)
            && (a.1[i] - c.1[i]).abs() < 1e-9)
    };
    // A sketch can be turned half a turn in its face without changing the
    // face normal. Retain the recorded frame first for the solid check.
    let (axes, origin) = frame;
    let turned = ([axes[0].map(|v| -v), axes[1].map(|v| -v), axes[2]], origin);
    let mut result = vec![frame];
    for candidate in candidates.into_iter().chain([turned]) {
        if !result.iter().any(|previous| same(previous, &candidate)) {
            result.push(candidate);
        }
    }
    if result.len() == 1 { Some(Got::One(frame)) } else { Some(Got::Many(result)) }
}

fn face_frame_candidates_at(b: &[u8], s0: usize) -> Option<Got> {
    if s0 + 121 > b.len() {
        return None;
    }
    let d = |o: usize| super::f64_at(b, s0 + o);
    let origin = [d(0), d(8), d(16)];
    let normal = [d(24), d(32), d(40)];
    let x = [d(49), d(57), d(65)];
    let y = [d(73), d(81), d(89)];
    let z = [d(97), d(105), d(113)];
    let unit = |v: &V3| unitish(v) && (v.iter().map(|c| c * c).sum::<f64>() - 1.0).abs() < 1e-6;
    if !(unit(&x) && unit(&y) && unit(&z) && unit(&normal) && dot(&x, &y).abs() < 1e-6
        && origin.iter().all(|c| c.abs() < 100.0))
    {
        return None;
    }
    if dot(&x, &normal).abs() >= 1e-6 {
        // The stored axes can describe a different orientation from the face normal.
        // Project their directions onto the face to obtain valid sketch candidates.
        if dot(&x, &z).abs() >= 1e-6 || dot(&y, &z).abs() >= 1e-6 {
            return None;
        }
        let norm = dot(&normal, &normal).sqrt();
        let n = normal.map(|c| c / norm);
        let mut frames: Vec<Frame> = Vec::new();
        for axis in [x, z, y] {
            let d = dot(&axis, &n);
            let projected = [axis[0] - d * n[0], axis[1] - d * n[1], axis[2] - d * n[2]];
            let length = dot(&projected, &projected).sqrt();
            if length < 0.5 {
                continue;
            }
            let direction = projected.map(|c| c / length);
            if frames.iter().any(|(frame, _)| dot(&direction, &frame[0]).abs() > 1.0 - 1e-6) {
                continue;
            }
            for sign in [1.0, -1.0] {
                let u = direction.map(|c| sign * c);
                frames.push(([u, cross(&n, &u), n], origin));
            }
        }
        // The stored axes can also be columns of the sketch frame. Projecting
        // the rows does not generally recover the column's x direction.
        let tx = [x[0], y[0], z[0]];
        let tz = [x[2], y[2], z[2]];
        if dot(&tx, &n).abs() < 1e-6 && (dot(&tz, &n).abs() - 1.0).abs() < 1e-6
            && !frames.iter().any(|(frame, _)| dot(&tx, &frame[0]).abs() > 1.0 - 1e-6)
        {
            for sign in [1.0, -1.0] {
                let u = tx.map(|c| sign * c);
                frames.push(([u, cross(&n, &u), n], origin));
            }
        }
        return if frames.is_empty() { None } else { Some(Got::Many(frames)) };
    }
    let n = normal;
    let y2 = cross(&n, &x);
    let first = ([x, y2, n], origin);
    // the record's own axes: where its z points into the part its y is the other way from y2,
    // and some files' sketches are drawn in it: a second candidate, the rebuild check chooses
    if dot(&y, &y2) < 0.0 {
        // Also try the frame turned half a turn about the face normal.
        let turned = ([x.map(|c| -c), y2.map(|c| -c), n], origin);
        return Some(Got::Many(vec![first, ([x, y, cross(&x, &y)], origin), turned]));
    }
    Some(Got::One(first))
}

/// A face record whose axes aren't stored (some versions keep only the face's origin and normal,
/// then a box): the sketch's x axis along each world axis projected onto the face, both ways, as
/// candidate frames for the rebuild check to choose between.
pub fn face_candidates(b: &[u8], recs: &[Record], after: usize, end: usize) -> Vec<Frame> {
    let hi = (after + 1500).min(end);
    let mut starts: Vec<usize> = recs
        .iter()
        .filter(|r| after <= r.offset && r.offset <= hi && r.cls == "moFaceRefPlnData_c")
        .take(1)
        .map(|r| data_start(b, r))
        .collect();
    if starts.is_empty() {
        // its class not named (the numbering drifts): the first unit vector after the reference
        // is the face's normal, the three doubles before it its origin
        let stop = hi.min(b.len().saturating_sub(24));
        for k in (after + 24)..stop.max(after + 24) {
            let n: [f64; 3] = f64s(b, k);
            if unitish(&n) && (n.iter().map(|c| c * c).sum::<f64>() - 1.0).abs() < 1e-9 {
                starts.push(k - 24);
                break;
            }
        }
    }
    let Some(&s0) = starts.first() else { return vec![] };
    if s0 + 48 > b.len() {
        return vec![];
    }
    let v: [f64; 6] = f64s(b, s0);
    let origin = [v[0], v[1], v[2]];
    let n = [v[3], v[4], v[5]];
    if (n.iter().map(|c| c * c).sum::<f64>() - 1.0).abs() > 1e-6 || origin.iter().any(|c| c.abs() >= 100.0) {
        return vec![];
    }
    let mut out = Vec::new();
    for a in FRONT {
        let dt = dot(&a, &n);
        let x = [a[0] - dt * n[0], a[1] - dt * n[1], a[2] - dt * n[2]];
        let ln = x.iter().map(|c| c * c).sum::<f64>().sqrt();
        if ln < 0.5 {
            continue; // (nearly) along the normal
        }
        let x = [x[0] / ln, x[1] / ln, x[2] / ln];
        for sgn in [1.0, -1.0] {
            let xs = [sgn * x[0], sgn * x[1], sgn * x[2]];
            out.push(([xs, cross(&n, &xs), n], origin));
        }
    }
    out
}

/// A plane on a face (moFaceRefPlnData_c after a -1 plane reference). Found by its class, or else
/// by its layout, for files where stray bytes have thrown the numbering off.
pub fn face_plane(b: &[u8], recs: &[Record], after: usize) -> Option<Got> {
    for r in recs {
        if r.offset < after {
            continue;
        }
        if r.offset > after + 1500 {
            break;
        }
        if r.cls == "moFaceRefPlnData_c" {
            return face_frame_at(b, data_start(b, r));
        }
    }
    let stop = (after + 1500).min(b.len().saturating_sub(121));
    (after..stop.max(after)).find_map(|s0| face_frame_at(b, s0))
}

/// A plane object after a -1 plane reference that stores only its origin and unit normal
/// (`moRefPlane_c`: origin, normal, a flag byte, no axes). The sketch's axes aren't stored, so the
/// standard plane's for that normal and its mirror are both offered and the rebuild check chooses.
pub fn origin_normal_plane(b: &[u8], recs: &[Record], after: usize) -> Vec<Frame> {
    let Some(r) = recs.iter().find(|r| after <= r.offset && r.offset < after + 40 && r.cls == "moRefPlane_c") else { return vec![] };
    let end = recs.iter().find(|x| x.offset > r.offset).map_or(r.offset + 600, |x| x.offset);
    let stop = end.min(r.offset + 600).min(b.len().saturating_sub(49));
    for s0 in r.offset..stop.max(r.offset) {
        let o: [f64; 3] = f64s(b, s0);
        let n: [f64; 3] = f64s(b, s0 + 24);
        if !o.iter().chain(n.iter()).all(|c| !c.is_nan() && c.abs() < 100.0) || (n.iter().map(|c| c * c).sum::<f64>() - 1.0).abs() > 1e-9 {
            continue;
        }
        if o.iter().any(|&c| c != 0.0 && c.abs() < 1e-300) {
            continue; // denormals: not a coordinate
        }
        let mut k = 0;
        for a in 1..3 {
            if n[a].abs() > n[k].abs() {
                k = a;
            }
        }
        if (n[k].abs() - 1.0).abs() > 1e-9 || o[k] == 0.0 || o[k].abs() < 1e-12 || ![0u8, 1, 0x80].contains(&b[s0 + 48]) {
            continue;
        }
        let sg = if n[k] > 0.0 { 1.0 } else { -1.0 };
        let x = if k == 0 { [0.0, 0.0, -sg] } else { [sg, 0.0, 0.0] };
        let mx = [-x[0], -x[1], -x[2]];
        // the first that reads is the record's; later ones are the same doubles read shifted
        return vec![([x, cross(&n, &x), n], o), ([mx, cross(&n, &mx), n], o)];
    }
    vec![]
}

/// A plane read: one frame, or candidates to try.
#[derive(Clone, Debug)]
pub enum Got {
    One(Frame),
    Many(Vec<Frame>),
}

fn next_by_off(by_off: &ByOff, after: usize) -> Option<Frame> {
    by_off.range(after..after + 400).next().map(|(_, f)| *f)
}

/// The plane reference written right before recs[k] (a sketch or a feature), read.
pub fn plane_before(b: &[u8], recs: &[Record], k: usize, by_id: &ById, by_off: &ByOff) -> (Option<Got>, String) {
    match ref_before(recs, k) {
        Some(j) => plane_from_ref(b, recs, recs[j].offset, recs[j].new_class, by_id, by_off),
        None => (None, "no plane reference before it".into()),
    }
}

fn ref_before(recs: &[Record], k: usize) -> Option<usize> {
    let mut j = k as isize - 1;
    while j >= 0 && recs[j as usize].cls.starts_with("pre") && recs[k].offset - recs[j as usize].offset < 600 {
        j -= 1;
    }
    if j < 0 || recs[j as usize].cls != "moCompRefPlane_c" || recs[k].offset - recs[j as usize].offset >= 600 {
        return None;
    }
    Some(j as usize)
}

pub fn plane_from_ref(b: &[u8], recs: &[Record], off: usize, new_class: bool, by_id: &ById, by_off: &ByOff) -> (Option<Got>, String) {
    let Some((pid, after)) = plane_record(b, off, new_class) else {
        return (None, "plane reference not read".into());
    };
    if let Some(t) = triads(b, after, after + 200).next() {
        return (Some(referenced_rotation_frame(frame_at(b, t), pid, by_id)), "rotation in the plane reference".into());
    }
    if pid == 0xFFFF_FFFF {
        if let Some(g) = face_plane(b, recs, after) {
            return (Some(g), "face the sketch is on".into());
        }
        if let Some(f) = next_by_off(by_off, after) {
            return (Some(Got::One(f)), "plane object after the reference".into());
        }
        let c = face_candidates(b, recs, after, after + 1500);
        if !c.is_empty() {
            return (Some(Got::Many(c)), "face the sketch is on, its axes tried".into());
        }
        let on = origin_normal_plane(b, recs, after);
        if !on.is_empty() {
            return (Some(Got::Many(on)), "plane by origin and normal, its axes tried".into());
        }
        return (None, "sketch on a face: plane not read".into());
    }
    match by_id.get(&pid) {
        Some(f) => (Some(Got::One(*f)), format!("plane feature {pid}")),
        None => (None, format!("plane feature {pid} not found")),
    }
}

pub fn ref_shape() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s-u)[\x00-\xff][\x80-\xff][\x00-\xff][\x80-\xff]\x02\x00(?:\x00{40}|\x00{20,39}\x01\x00{1,20})").unwrap())
}

/// Python's `pattern.finditer(b, lo, hi)`: the matches inside b[lo..hi], offsets in b.
pub fn finditer(re: &Regex, b: &[u8], lo: usize, hi: usize) -> Vec<usize> {
    let hi = hi.min(b.len());
    if lo >= hi {
        return vec![];
    }
    re.find_iter(&b[lo..hi]).map(|m| m.start() + lo).collect()
}

/// A plane reference: (offset, brings in its class).
pub type RefAt = (usize, bool);

/// Plane references between two offsets: the records numbered as moCompRefPlane_c, or else
/// anything with their shape (tag, sub-tag, `02 00`, a long zero run) whose plane id reads, for
/// files where stray bytes have thrown the numbering off.
pub fn plane_refs(b: &[u8], recs: &[Record], lo: usize, hi: usize) -> Vec<RefAt> {
    let refs: Vec<RefAt> = recs
        .iter()
        .filter(|x| lo < x.offset && x.offset < hi && x.cls == "moCompRefPlane_c")
        .map(|x| (x.offset, x.new_class))
        .collect();
    if !refs.is_empty() {
        return refs;
    }
    finditer(ref_shape(), b, lo, hi).into_iter().filter(|&o| plane_record(b, o, false).is_some()).map(|o| (o, false)).collect()
}

/// A sketch's plane written inside its own records: a Hole Wizard hole's placement sketch lists
/// its points first, then the plane reference (`moCompRefPlane_c`) and the face it is on.
///
/// `last`: take the last reference that reads. Outside points and lines the sketch is
/// dimensioned to bring plane references of their own, written before the sketch's.
pub fn plane_inside(b: &[u8], recs: &[Record], s: usize, e: usize, by_id: &ById, by_off: &ByOff, last: bool) -> (Option<Got>, String) {
    let named: Vec<RefAt> = recs
        .iter()
        .filter(|r| s <= r.offset && r.offset < e && r.cls == "moCompRefPlane_c")
        .map(|r| (r.offset, r.new_class))
        .collect();
    // where the numbering drifts, by their shape (as plane_refs); a named one may not read
    let shaped: Vec<RefAt> = finditer(ref_shape(), b, s, e).into_iter().map(|o| (o, false)).collect();
    let mut all: Vec<RefAt> = named.iter().copied().chain(shaped.into_iter().filter(|x| !named.iter().any(|n| n.0 == x.0))).collect();
    if last {
        all.sort_by(|x, y| y.cmp(x));
    }
    for (off, new_class) in all {
        let Some((pid, after)) = plane_record(b, off, new_class) else { continue };
        if let Some(t) = triads(b, after, after + 200).next() {
            return (Some(referenced_rotation_frame(frame_at(b, t), pid, by_id)), "rotation in its plane reference".into());
        }
        if pid == 0xFFFF_FFFF {
            if let Some(g) = face_plane(b, recs, after) {
                return (Some(g), "face it is on (after its points)".into());
            }
            if let Some(f) = next_by_off(by_off, after) {
                return (Some(Got::One(f)), "plane object after its plane reference (after its points)".into());
            }
            // the plane object's frame by its shape (nine orthonormal doubles, a translation),
            // where the numbering drifts and its class isn't named
            if let Some(t) = triads(b, after, (after + 1500).min(e)).next() {
                return (Some(Got::One(frame_at(b, t))), "frame after its plane reference, by shape (after its points)".into());
            }
            let c = face_candidates(b, recs, after, e);
            if !c.is_empty() {
                return (Some(Got::Many(c)), "face it is on (after its points), its axes tried".into());
            }
            let on = origin_normal_plane(b, recs, after);
            if !on.is_empty() {
                return (Some(Got::Many(on)), "plane by origin and normal (after its points), its axes tried".into());
            }
        } else if let Some(f) = by_id.get(&pid) {
            return (Some(Got::One(*f)), format!("plane feature {pid} (after its points)"));
        }
    }
    (None, String::new())
}

/// The plane of the sketch whose record is recs[k]: the plane reference written right before it.
pub fn sketch_plane(b: &[u8], recs: &[Record], k: usize, by_id: &ById, by_off: &ByOff) -> (Option<Got>, String) {
    // a sketch drawn in an assembly on a plane of another part: its reference names the
    // component (`moContextUnitComponent_c`) where a plane's id would be, and the plane's frame
    // follows the component's name and the plane's size, before the sketch
    if k >= 2 && recs[k - 1].cls == "moContextUnitComponent_c" && recs[k - 2].cls == "moCompRefPlane_c" && recs[k].offset - recs[k - 2].offset < 1500 {
        if let Some(t) = triads(b, recs[k - 2].offset, recs[k].offset).next() {
            return (Some(Got::One(frame_at(b, t))), "plane of the part it was drawn on in the assembly".into());
        }
    }
    let Some(j) = ref_before(recs, k) else { return (None, "no plane reference before the sketch".into()) };
    let (got, how) = plane_from_ref(b, recs, recs[j].offset, recs[j].new_class, by_id, by_off);
    // the same reader, worded for a sketch
    let how = match how.as_str() {
        "sketch on a face: plane not read" | "plane reference not read" => how,
        h => h.to_string(),
    };
    (got, how)
}

#[cfg(test)]
mod tests {
    #[test]
    fn complete_face_frame_checks_inverse_translation_and_prefers_columns() {
        let rows = [[0., 1., 0.], [0., 0., 1.], [1., 0., 0.]];
        let axes = [[0., 0., 1.], [1., 0., 0.], [0., 1., 0.]];
        let origin = [0.2, 0.3, 0.4];
        let shift = [-0.4, -0.2, -0.3];
        let data = |matrix: [[f64; 3]; 3], normal: [f64; 3], flag: u8, translation: [f64; 3]| {
            let mut b = Vec::new();
            for x in origin.into_iter().chain(normal) { b.extend(x.to_le_bytes()); }
            b.push(flag);
            for x in matrix.into_iter().flatten().chain(translation) { b.extend(x.to_le_bytes()); }
            b
        };
        let b = data(rows, axes[2], 1, shift);
        assert_eq!(super::recorded_face_frame(&b, 0), Some((axes, origin)));
        match super::face_frame_at(&b, 0).unwrap() {
            super::Got::One(f) => assert_eq!(f, (axes, origin)),
            super::Got::Many(fs) => assert_eq!(fs[0], (axes, origin)),
        }
        for bad in [data(rows, axes[2], 2, shift), data(rows, [0., 0., 1.], 1, shift),
                    data(rows, axes[2], 1, [0.; 3]), data([[1., 0., 0.]; 3], axes[2], 1, shift)] {
            assert_eq!(super::recorded_face_frame(&bad, 0), None);
        }
        assert_eq!(super::recorded_face_frame(&b[..144], 0), None);
    }

    #[test]
    fn absolute_plane_uses_its_recorded_origin() {
        use crate::archive::Record;
        let axes = [[0., 1., 0.], [0., 0., 1.], [1., 0., 0.]];
        let origin = [0.2, 0.3, 0.4];
        let mut prefix = vec![0, 0x80, 1, 0x80, 0xff, 0xfe, 0xff, 1, b'P', 0];
        prefix.extend([0; 7]);
        prefix.push(0x40);
        prefix.extend(73u16.to_le_bytes());
        let records = vec![
            Record { offset: 0, number: 1, cls: "moRefPlane_c".into(), new_class: false },
            Record { offset: prefix.len(), number: 2, cls: "moAbsoluteRefPlnData_c".into(), new_class: false },
        ];
        let data = |normal: [f64; 3], rotation: [[f64; 3]; 3], translation: [f64; 3], flag: u8| {
            let mut b = prefix.clone();
            b.extend([2, 0x80]);
            for x in origin.into_iter().chain(normal) { b.extend(x.to_le_bytes()); }
            b.push(flag);
            for x in rotation.into_iter().flatten().chain(translation) { b.extend(x.to_le_bytes()); }
            b.extend([0; 16]);
            b
        };
        let t = prefix.len() + 2 + 49;
        for translation in [[-0.3, -0.4, -0.2], [-0.4, -0.2, -0.3]] {
            let b = data(axes[2], axes, translation, 0);
            assert_eq!(super::absolute_plane_origin(&b, &records, 0, t), Some(origin));
            let (ids, offsets) = super::plane_frames(&b, &records);
            assert_eq!(ids.get(&73), Some(&(axes, origin)));
            assert_eq!(offsets.get(&0), Some(&(axes, origin)));
        }
        for b in [data([0., 0., 1.], axes, [-0.3, -0.4, -0.2], 0),
                  data(axes[2], axes, [0.; 3], 0),
                  data(axes[2], [[1., 0., 0.]; 3], [-0.3, -0.4, -0.2], 0),
                  data(axes[2], axes, [-0.3, -0.4, -0.2], 2)] {
            assert_eq!(super::absolute_plane_origin(&b, &records, 0, t), None);
        }
        let b = data(axes[2], axes, [-0.3, -0.4, -0.2], 0);
        assert_eq!(super::absolute_plane_origin(&b[..t + 95], &records, 0, t), None);
        let mut other = records.clone();
        other[1].cls = "other".into();
        assert_eq!(super::absolute_plane_origin(&b, &other, 0, t), None);
    }

    #[test]
    fn a_placement_sketchs_own_reference_is_the_last() {
        use super::{ById, ByOff, Got};
        let mut b = Vec::new();
        for fid in [73u32, 74] {
            b.extend([1, 0x80, 2, 0x80, 2, 0]);
            b.extend([0; 41]);
            b.extend(fid.to_le_bytes());
            b.extend([0; 300]);
        }
        let axes = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        let ids = ById::from([(73, (axes, [0.; 3])), (74, (axes, [0., 0., 0.1]))]);
        let origin = |last| match super::plane_inside(&b, &[], 0, b.len(), &ids, &ByOff::new(), last).0 {
            Some(Got::One((_, t))) => t,
            _ => panic!("expected one frame"),
        };
        assert_eq!(origin(false), [0.; 3]);
        assert_eq!(origin(true), [0., 0., 0.1]);
    }

    #[test]
    fn named_plane_confirms_inverse_reference_translation() {
        use super::{ById, ByOff, Got};
        use crate::archive::Record;

        let axes = [[0., 1., 0.], [0., 0., 1.], [1., 0., 0.]];
        let origin = [0.2, 0.3, 0.4];
        let translation: [f64; 3] = [-0.4, -0.2, -0.3];
        let named = (axes, origin);
        let raw = (axes, translation);
        let mut b = vec![1, 0x80, 2, 0x80, 2, 0];
        b.extend([0; 41]);
        b.extend([0xff; 16]);
        b.extend(18000u32.to_le_bytes());
        b.extend(73u32.to_le_bytes());
        for x in axes.into_iter().flatten().chain(translation) { b.extend(x.to_le_bytes()); }
        b.extend([0; 16]);
        let ids = ById::from([(73, named)]);
        let offsets = ByOff::new();
        let reference = Record { offset: 0, number: 1, cls: "moCompRefPlane_c".into(), new_class: false };
        let check = |got| match got {
            Some(Got::Many(frames)) => assert_eq!(frames, vec![named, raw]),
            _ => panic!("expected corroborated and recorded frames"),
        };
        check(super::plane_from_ref(&b, &[reference.clone()], 0, false, &ids, &offsets).0);
        check(super::plane_inside(&b, &[reference], 0, b.len(), &ids, &offsets, false).0);
        let one = |got| match got {
            Got::One(frame) => assert_eq!(frame, raw),
            _ => panic!("expected the recorded frame"),
        };
        one(super::referenced_rotation_frame(raw, 74, &ids));
        one(super::referenced_rotation_frame(raw, u32::MAX, &ById::from([(u32::MAX, named)])));
        one(super::referenced_rotation_frame(raw, 73, &ById::from([(73, (super::FRONT, origin))])));
        one(super::referenced_rotation_frame(raw, 73, &ById::from([(73, (axes, [0.7, 0.8, 0.9]))])));
        one(super::referenced_rotation_frame(raw, 73, &ById::from([(73, raw)])));
    }

    #[test]
    fn plane_record_rejects_truncated_references() {
        let mut record = vec![1, 0x80, 2, 0x80, 2, 0];
        record.extend([0; 41]);
        let start_ff = record.len();
        record.extend([0xff; 16]);
        record.extend(18000u32.to_le_bytes());
        record.extend(73u32.to_le_bytes());
        for end in (0..start_ff + 4).chain(start_ff + 16..record.len()) {
            assert_eq!(super::plane_record(&record[..end], 0, false), None);
        }
        assert_eq!(super::plane_record(&record, 0, false), Some((73, record.len())));
        let mut new_record = vec![0xff, 0xff, 1, 0, 1, 0, b'X'];
        new_record.extend(&record[2..]);
        for end in (0..start_ff + 9).chain(start_ff + 21..new_record.len()) {
            assert_eq!(super::plane_record(&new_record[..end], 0, true), None);
        }
        assert_eq!(super::plane_record(&new_record, 0, true), Some((73, new_record.len())));
    }

    #[test]
    fn face_frame_accepts_axes_stored_as_columns() {
        let rows = [[-2.0 / 3.0, 2.0 / 15.0, 11.0 / 15.0],
                    [2.0 / 3.0, -1.0 / 3.0, 2.0 / 3.0],
                    [1.0 / 3.0, 14.0 / 15.0, 2.0 / 15.0]];
        let x = [rows[0][0], rows[1][0], rows[2][0]];
        let normal = [rows[0][2], rows[1][2], rows[2][2]];
        let origin = [0.1_f64, 0.2, 0.3];
        let mut b = Vec::new();
        for v in origin.into_iter().chain(normal) { b.extend(v.to_le_bytes()); }
        b.push(1);
        for v in rows.into_iter().flatten() { b.extend(v.to_le_bytes()); }
        let super::Got::Many(frames) = super::face_frame_at(&b, 0).unwrap()
            else { panic!("expected candidate frames") };
        let near = |a: [f64; 3], c: [f64; 3]| (0..3).all(|i| (a[i] - c[i]).abs() < 1e-9);
        assert!(frames.iter().any(|(f, _)| near(f[0], x)));
        assert!(frames.iter().any(|(f, _)| near(f[0], x.map(|v| -v))));
        assert!(frames.iter().all(|(f, p)| near(f[2], normal) && *p == origin
            && super::dot(&f[0], &f[2]).abs() < 1e-9));
    }

    #[test]
    fn face_frame_projects_stored_axes_onto_the_face() {
        fn record(normal: [f64; 3], z: [f64; 3]) -> Vec<u8> {
            let mut b = Vec::new();
            for c in [0.1, 0.2, 0.3].into_iter().chain(normal) {
                b.extend(c.to_le_bytes());
            }
            b.push(1);
            for c in [1.0, 0.0, 0.0, 0.0, 1.0, 0.0].into_iter().chain(z) {
                b.extend(c.to_le_bytes());
            }
            b
        }
        let z = [0.0, 0.0, 1.0];
        let super::Got::Many(frames) = super::face_frame_at(&record([-1.0, 0.0, 0.0], z), 0).unwrap()
            else { panic!("expected candidate frames") };
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0], ([[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]], [0.1, 0.2, 0.3]));
        let t = 0.5_f64.sqrt();
        let super::Got::Many(oblique) = super::face_frame_at(&record([t, t, 0.0], z), 0).unwrap()
            else { panic!("expected candidate frames") };
        for (axes, _) in frames.iter().chain(&oblique) {
            for (a, b) in [(0, 1), (0, 2), (1, 2)] {
                assert!(super::dot(&axes[a], &axes[b]).abs() < 1e-9);
            }
            for a in axes {
                assert!((super::dot(a, a) - 1.0).abs() < 1e-9);
            }
        }
        assert!(matches!(super::face_frame_at(&record([0.0, 0.0, 1.0], z), 0), Some(super::Got::One(_))));
        assert!(super::face_frame_at(&record([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), 0).is_none());
        assert!(super::face_frame_at(&record([f64::NAN, 0.0, 0.0], z), 0).is_none());
    }

    #[test]
    fn recovers_a_named_plane_when_its_class_was_not_numbered() {
        let mut b = vec![0xff, 0xfe, 0xff, 1, b'P', 0];
        b.extend([0u8; 7]);
        b.push(0x40);
        b.extend(73u16.to_le_bytes());
        let axes: [f64; 12] = [0.6, 0.8, 0.0, -0.8, 0.6, 0.0, 0.0, 0.0, 1.0, 0.1, 0.2, 0.3];
        for x in axes { b.extend(x.to_le_bytes()); }
        b.push(0);
        let (ids, _) = super::plane_frames(&b, &[]);
        assert_eq!(ids.get(&73), Some(&([[0.6, 0.8, 0.0], [-0.8, 0.6, 0.0], [0.0, 0.0, 1.0]], [0.1, 0.2, 0.3])));
    }

    #[test]
    fn plane_record_flag_then_bare_minus_one() {
        let mut b = vec![0x16, 0x81, 0x83, 0x80, 0x02, 0x00];
        b.extend([0u8; 29]);
        b.push(1);
        b.extend([0u8; 11]);
        b.extend([0xffu8; 4]);
        b.extend([0x00, 0x8d]);
        assert_eq!(super::plane_record(&b, 0, false), Some((0xFFFF_FFFF, b.len() - 2)));
    }

    use super::square_plane_by_shape;

    #[test]
    fn square_plane_height_by_shape() {
        let put = |v: [f64; 6]| {
            let mut b = vec![0u8; 333];
            v.iter().for_each(|x| b.extend(x.to_le_bytes()));
            b.extend([0u8; 100]);
            b
        };
        assert_eq!(square_plane_by_shape(&put([0.0, 0.0, 0.054, 0.0, 0.0, 1.0]), &[], 0), Some([0.0, 0.0, 0.054]));
        // on the plane itself, or not parallel to it
        assert_eq!(square_plane_by_shape(&put([0.0, 0.0, 0.0, 0.0, 0.0, 1.0]), &[], 0), None);
        assert_eq!(square_plane_by_shape(&put([0.0, 0.0, 0.054, 0.0, 1.0, 0.0]), &[], 0), None);
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    #[test]
    fn a_slash_is_a_path_unless_keywords_lists_that_feature() {
        let (cls, text) = ("moHoleWzd_c", "15/64 (0.23438) Diameter Hole1");
        let mut b = vec![0xff, 0xff, 1, 0, cls.len() as u8, 0];
        b.extend(cls.bytes());
        b.extend([4, 0x80, 0xff, 0xfe, 0xff, text.len() as u8]);
        b.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        b.extend([0; 16]);
        let r = Record { offset: 0, number: 1, cls: cls.into(), new_class: true };
        let listed = |n: &str| std::collections::HashSet::from([n.to_string()]);
        assert_eq!(name(&b, &r), None);
        assert_eq!(listed_name(&b, &r, &listed("another")), None);
        assert_eq!(listed_name(&b, &r, &listed(text)).as_deref(), Some(text));
    }
}

#[cfg(test)]
mod own_transform_tests {
    use super::*;

    const TOP: [V3; 3] = [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
    const HALF_TURN: [V3; 3] = [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]];
    const CLOSE: [u8; 11] = [4, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0];

    fn stored(axes: Option<[V3; 3]>, t: V3) -> Vec<u8> {
        let mut b = vec![u8::from(axes.is_some())];
        if let Some(a) = axes {
            b.extend((0..3).flat_map(|k| [a[0][k], a[1][k], a[2][k]]).flat_map(f64::to_le_bytes));
        }
        b.extend(t.into_iter().chain([1.0]).flat_map(f64::to_le_bytes));
        b
    }

    fn record(parts: &[&[u8]]) -> Vec<u8> {
        let mut b = vec![7; 120];
        b.extend(parts.concat());
        b.extend([9; 2500]);        // (what else the record holds after it)
        b
    }

    fn near(a: Frame, b: Frame) -> bool {
        a.0.iter().flatten().chain(&a.1).zip(b.0.iter().flatten().chain(&b.1)).all(|(x, y)| (x - y).abs() < 1e-12)
    }

    #[test]
    fn one_transform_places_the_sketch_far_from_the_end_of_its_record() {
        let b = record(&[&stored(Some(TOP), [0.0, 0.0, -0.01]), &[0; 3], &CLOSE]);
        assert!(near(own_transform(&b, 0, b.len()).unwrap(), (TOP, [0.0, 0.01, 0.0])));
    }

    #[test]
    fn one_that_does_not_turn_is_stored_without_a_rotation() {
        let b = record(&[&stored(None, [0.002, 0.0, 0.0]), &[0; 3], &CLOSE]);
        assert!(near(own_transform(&b, 0, b.len()).unwrap(), ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [-0.002, 0.0, 0.0])));
    }

    #[test]
    fn a_second_one_turns_and_moves_the_sketch_in_its_plane() {
        let b = record(&[&stored(Some(TOP), [0.0, 0.0, -0.01]), &[0, 1, 0], &stored(Some(HALF_TURN), [0.003, 0.0, 0.0]), &[0], &CLOSE]);
        let want = ([[-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]], [0.003, 0.01, 0.0]);
        assert!(near(own_transform(&b, 0, b.len()).unwrap(), want));
    }

    #[test]
    fn a_transform_nothing_closes_is_not_the_sketchs() {
        let b = record(&[&stored(Some(TOP), [0.0; 3]), &[5; 14]]);
        assert!(own_transform(&b, 0, b.len()).is_none());
        // (nor one cut off at the start)
        let cut = [&stored(Some(TOP), [0.0; 3])[60..], &[0; 3], &CLOSE].concat();
        assert!(own_transform(&cut, 0, cut.len()).is_none_or(|f| f.0 != TOP));
    }
}
