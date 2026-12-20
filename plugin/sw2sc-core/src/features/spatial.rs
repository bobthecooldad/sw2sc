//! Straight segments of a 3D sketch, from the model-space points' line handles.
//! Unknown, incomplete and curved handles leave the sketch marked partial.
use std::collections::{BTreeMap, HashMap, HashSet};

use super::{find_in, f64_at, u16_at, u32_at};
use super::sketch::Tags;

pub type SpatialLine = (u16, [f64; 3], [f64; 3]);

fn line_key(a: [f64; 3], b: [f64; 3]) -> ([u64; 3], [u64; 3]) {
    let bits = |p: [f64; 3]| p.map(|v| if v == 0.0 { 0 } else { v.to_bits() });
    let (a, b) = (bits(a), bits(b));
    if a <= b { (a, b) } else { (b, a) }
}

/// Segment flags distinguish construction lines from model geometry. The
/// segment's point positions and the point handles have separate ids.
type LineKey = ([u64; 3], [u64; 3]);

fn flags_for<F>(segments: &[(usize, usize, u16)], resolve: F) -> HashMap<LineKey, u8>
where F: Fn(usize) -> Option<[f64; 3]> {
    let mut flags = HashMap::new();
    for &(a, c, flag) in segments {
        if a == c { continue }
        if let (Some(a), Some(c)) = (resolve(a), resolve(c)) {
            if a != c { *flags.entry(line_key(a, c)).or_insert(0) |= 1 << flag; }
        }
    }
    flags
}

fn line_flags(b: &[u8], start: usize, end: usize, line_pairs: &HashSet<LineKey>) -> HashMap<LineKey, u8> {
    let (mut points, mut segments) = (Vec::new(), Vec::new());
    let mut by_id: HashMap<u32, Option<[f64; 3]>> = HashMap::new();
    let mut i = start.min(end);
    while let Some(h) = find_in(b, &[0xff, 0xff], i, end) {
        i = h + 2;
        if h < 4 || h + 35 > end || !matches!(b[h + 2], 7 | 31) || b[h + 3] != 0
            || b[h + 13..h + 17] != [0, 0, 0x80, 0xbf] || b[h + 33..h + 35] != [0x80, 0xbf]
        { continue }
        let Some(f0) = find_in(b, &[0xf0, 0x3f], h, end.min(h + 80)) else { continue };
        if f0 < h + 6 { continue }
        let j = f0 - 6;
        if j + 8 > end || b[j..j + 8] != 1.0f64.to_le_bytes() { continue }
        let t = j + if j + 16 <= end && b[j + 8..j + 16] == [0; 8] { 16 } else { 8 };
        if t + 2 <= end && b[t..t + 2] == [0x0e, 0] {
            let p = if t + 26 <= end {
                let p = [f64_at(b, t + 2), f64_at(b, t + 10), f64_at(b, t + 18)];
                p.iter().all(|v| v.is_finite() && v.abs() < 10.0).then_some(p)
            } else { None };
            points.push(p);
            let id = u32_at(b, h - 4);
            if id <= 0xffff {
                // Repeated ids with conflicting coordinates cannot identify a point.
                by_id.entry(id).and_modify(|old| { if *old != p { *old = None; } }).or_insert(p);
            }
        } else if t + 32 <= end && b[t + 28..t + 32] == [0xff, 0xff, 31, 0] {
            let (a, c, flag) = (u16_at(b, t) as usize, u16_at(b, t + 2) as usize, u16_at(b, t + 4));
            if flag <= 1 { segments.push((a, c, flag)); }
        }
    }
    let positions = flags_for(&segments, |i| points.get(i).copied().flatten());
    let ids = flags_for(&segments, |i| by_id.get(&(i as u32 + 1)).copied().flatten());
    // Switch numbering only with at least two independently matched normal lines.
    let score = |flags: &HashMap<LineKey, u8>| line_pairs.iter().filter(|p| flags.get(*p) == Some(&2)).count();
    let mut positions = positions;
    if score(&ids) >= 2 && score(&ids) > score(&positions) {
        // Keep positional evidence where the selected id mapping has none.
        // Explicit id flags take precedence, including conflicts.
        positions.extend(ids);
    }
    positions
}

pub fn read_spatial_lines(b: &[u8], start: usize, end: usize, tags: &Tags) -> Vec<SpatialLine> {
    let end = end.min(b.len());
    let mut groups: BTreeMap<u16, Vec<[f64; 3]>> = BTreeMap::new();
    let mut bad = HashSet::new();
    let mut i = start.min(end);
    while let Some(h) = find_in(b, b"\xff\xff", i, end) {
        i = h + 2;
        if h < 4 || h + 35 > end || !matches!(b[h + 2], 7 | 31) || b[h + 3] != 0
            || b[h + 13..h + 17] != [0, 0, 0x80, 0xbf] || b[h + 33..h + 35] != [0x80, 0xbf]
            || u32_at(b, h - 4) > 0xffff
        {
            continue;
        }
        let Some(f0) = find_in(b, &[0xf0, 0x3f], h, end.min(h + 80)) else { continue };
        if f0 < h + 6 { continue }
        let j = f0 - 6;
        if j + 18 > end || b[j..j + 8] != 1.0f64.to_le_bytes() { continue }
        let k = j + if b[j + 8..j + 16] == [0; 8] { 18 } else { 10 };
        if k + 28 > end { continue }
        let p = [f64_at(b, k), f64_at(b, k + 8), f64_at(b, k + 16)];
        if !p.iter().all(|v| v.is_finite() && v.abs() < 10.0) { continue }
        let kind_ok = matches!(u16_at(b, k + 24), 0 | 1 | 8);
        let mut x = k + 28;
        let mut finished = false;
        let mut handles = Vec::new();
        for _ in 0..16 {
            if x + 10 > end { break }
            let name = if b[x..x + 2] == [0xff, 0xff] {
                let size = u16_at(b, x + 4) as usize;
                if x + 6 + size > end { break }
                let name = String::from_utf8_lossy(&b[x + 6..x + 6 + size]).into_owned();
                x += 6 + size;
                name
            } else {
                let tag = u16_at(b, x);
                if tag & 0x8000 == 0 || tag == 0xffff {
                    finished = true;
                    break;
                }
                x += 2;
                tags.get(&(tag as u32)).cloned().unwrap_or_default()
            };
            if x + 10 > end || b[x + 2..x + 6] != [0xff; 4] { break }
            let cid = u16_at(b, x);
            x += 10;
            if name == "sgLineHandle" { handles.push(cid); }
        }
        // A damaged point cannot invalidate independently corroborated segments.
        // Any line named before the damage remains unresolved.
        for cid in handles {
            if !finished || !kind_ok {
                bad.insert(cid);
            } else {
                let points = groups.entry(cid).or_default();
                if !points.contains(&p) { points.push(p) }
            }
        }
    }
    let line_pairs: HashSet<LineKey> = groups.iter().filter(|(id, p)| !bad.contains(id) && p.len() == 2
        && (0..3).map(|i| (p[0][i] - p[1][i]).powi(2)).sum::<f64>().sqrt() >= 1e-9)
        .map(|(_, p)| line_key(p[0], p[1])).collect();
    let flags = line_flags(b, start, end, &line_pairs);
    groups.into_iter().filter(|(id, p)| !bad.contains(id) && p.len() == 2
        && (0..3).map(|i| (p[0][i] - p[1][i]).powi(2)).sum::<f64>().sqrt() >= 1e-9
        && flags.get(&line_key(p[0], p[1])) == Some(&2))
        .map(|(id, p)| (id, p[0], p[1])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(id: u32, xyz: [f64; 3], tag: u16) -> Vec<u8> {
        let mut b = vec![0; 48];
        b[0..4].copy_from_slice(&id.to_le_bytes());
        b[4..8].copy_from_slice(&[0xff, 0xff, 0x1f, 0]);
        b[17..21].copy_from_slice(&[0, 0, 0x80, 0xbf]);
        b[37..39].copy_from_slice(&[0x80, 0xbf]);
        b.extend(1.0f64.to_le_bytes());
        b.extend([0; 8]);
        b.extend(14u16.to_le_bytes());
        for v in xyz { b.extend(v.to_le_bytes()); }
        b.extend([0, 0, 1, 0]);
        b.extend(tag.to_le_bytes());
        b.extend(4u16.to_le_bytes());
        b.extend([0xff; 4]);
        b.extend([0; 4]);
        b.extend([0; 10]);
        b
    }

    fn segment(id: u32, a: u16, c: u16, flag: u16) -> Vec<u8> {
        let mut b = point(id, [0.; 3], 0x8010)[..48].to_vec();
        b.extend(1.0f64.to_le_bytes());
        b.extend([0; 8]);
        b.extend(a.to_le_bytes()); b.extend(c.to_le_bytes()); b.extend(flag.to_le_bytes());
        b.extend([0; 14]);
        for x in [0u16, 0, id as u16 + 1, 0, 0xffff, 31] { b.extend(x.to_le_bytes()); }
        b.extend([0; 48]);
        b
    }

    #[test]
    fn requires_two_complete_line_handles() {
        let tags = [(0x8010, "sgLineHandle".to_string())].into_iter().collect();
        let mut b = point(1, [0.0, 0.0, 0.01], 0x8010);
        assert!(read_spatial_lines(&b, 0, b.len(), &tags).is_empty());
        b.extend(point(2, [0.01, 0.0, 0.02], 0x8010));
        let points_end = b.len();
        assert!(read_spatial_lines(&b, 0, b.len(), &tags).is_empty());
        b.extend(segment(3, 0, 1, 1));
        assert_eq!(read_spatial_lines(&b, 0, b.len(), &tags), vec![(4, [0.0, 0.0, 0.01], [0.01, 0.0, 0.02])]);
        assert!(read_spatial_lines(&b, 0, points_end - 15, &tags).is_empty());
        let unknown = [(0x8010, "sgArcHandle".to_string())].into_iter().collect();
        assert!(read_spatial_lines(&b, 0, b.len(), &unknown).is_empty());
    }

    #[test]
    fn retains_complete_lines_in_a_partial_sketch() {
        let tags = [(0x8010, "sgLineHandle".to_string()), (0x8011, "sgArcHandle".to_string())].into_iter().collect();
        let a = [0.0, 0.0, 0.01]; let c = [0.01, 0.0, 0.02];
        let mut b = point(1, a, 0x8010);
        b.extend(point(2, c, 0x8010));
        b.extend(point(5, [0.0, 0.1, 0.0], 0x8011));
        let mut incomplete = point(3, [0.02, 0.0, 0.03], 0x8010);
        incomplete[96..98].copy_from_slice(&7u16.to_le_bytes());
        let mut invalid = point(4, [0.03, 0.0, 0.04], 0x8010);
        invalid[90..92].copy_from_slice(&13u16.to_le_bytes());
        invalid[96..98].copy_from_slice(&7u16.to_le_bytes());
        b.extend(incomplete); b.extend(invalid); b.extend(segment(6, 0, 1, 1));
        assert_eq!(read_spatial_lines(&b, 0, b.len(), &tags), vec![(4, a, c)]);
    }

    #[test]
    fn construction_and_conflicting_segments_are_not_model_wires() {
        let tags = [(0x8010, "sgLineHandle".to_string())].into_iter().collect();
        let mut b = point(1, [0., 0., 0.01], 0x8010);
        b.extend(point(2, [0.01, 0., 0.02], 0x8010));
        b.extend(segment(3, 0, 1, 0));
        assert!(read_spatial_lines(&b, 0, b.len(), &tags).is_empty());
        b.extend(segment(4, 0, 1, 1));
        assert!(read_spatial_lines(&b, 0, b.len(), &tags).is_empty());
    }

    #[test]
    fn sparse_point_ids_require_two_confirming_lines() {
        let tags = [(0x8010, "sgLineHandle".to_string())].into_iter().collect();
        let pts: [[f64; 3]; 6] = std::array::from_fn(|i| {
            let n = (i + 1) as f64;
            [n * 0.001, n * 0.002, n * 0.003]
        });
        let mut b = Vec::new();
        for ((id, cid), xyz) in [(1, 4), (4, 4), (8, 5), (11, 5), (15, 6), (18, 6)].into_iter().zip(pts) {
            let mut record = point(id, xyz, 0x8010);
            record[96..98].copy_from_slice(&(cid as u16).to_le_bytes());
            b.extend(record);
        }
        b.extend(segment(5, 0, 3, 1));
        b.extend(segment(6, 7, 10, 1));
        b.extend(segment(7, 14, 17, 0));
        assert_eq!(read_spatial_lines(&b, 0, b.len(), &tags), vec![(4, pts[0], pts[1]), (5, pts[2], pts[3])]);
        let mut duplicate = point(4, [0.07, 0.08, 0.09], 0x8010);
        duplicate[96..98].copy_from_slice(&99u16.to_le_bytes());
        b.extend(duplicate);
        assert!(read_spatial_lines(&b, 0, b.len(), &tags).is_empty());
    }

    #[test]
    fn id_mapping_keeps_uncontradicted_positional_evidence() {
        let tags = [(0x8010, "sgLineHandle".to_string())].into_iter().collect();
        let pts: [[f64; 3]; 6] = std::array::from_fn(|i| {
            let n = (i + 1) as f64;
            [n * 0.001, n * 0.002, n * 0.003]
        });
        let mut b = Vec::new();
        for ((id, cid), xyz) in [(30, 4), (31, 4), (1, 5), (4, 5), (8, 6), (11, 6)].into_iter().zip(pts) {
            let mut record = point(id, xyz, 0x8010);
            record[96..98].copy_from_slice(&(cid as u16).to_le_bytes());
            b.extend(record);
        }
        b.extend(segment(5, 0, 1, 1));
        b.extend(segment(6, 0, 3, 1));
        b.extend(segment(7, 7, 10, 1));
        assert_eq!(read_spatial_lines(&b, 0, b.len(), &tags),
                   vec![(4, pts[0], pts[1]), (5, pts[2], pts[3]), (6, pts[4], pts[5])]);
    }

    #[test]
    fn malformed_unrelated_point_does_not_discard_verified_line() {
        let tags = [(0x8010, "sgLineHandle".to_string())].into_iter().collect();
        let a = [0., 0., 0.01]; let c = [0.01, 0., 0.02];
        let mut b = point(1, a, 0x8010);
        b.extend(point(2, c, 0x8010));
        b.extend(segment(3, 0, 1, 1));
        let mut broken = point(5, [0.03, 0.02, 0.01], 0x8010);
        broken[98..102].copy_from_slice(&[0; 4]);
        b.extend(broken);
        assert_eq!(read_spatial_lines(&b, 0, b.len(), &tags), vec![(4, a, c)]);
    }

    #[test]
    fn damaged_point_naming_a_line_keeps_it_unresolved() {
        let tags = [(0x8010, "sgLineHandle".to_string())].into_iter().collect();
        let mut b = point(1, [0., 0., 0.01], 0x8010);
        b.extend(point(2, [0.01, 0., 0.02], 0x8010));
        b.extend(segment(3, 0, 1, 1));
        let mut broken = point(5, [0.03, 0.02, 0.01], 0x8010);
        broken[108..110].copy_from_slice(&0x8010u16.to_le_bytes());
        broken[110..112].copy_from_slice(&4u16.to_le_bytes());
        broken[112..116].fill(0);
        b.extend(broken);
        assert!(read_spatial_lines(&b, 0, b.len(), &tags).is_empty());
    }
}

#[cfg(test)]
mod wire_tests {
    use crate::features::{Sketch, FRONT};

    #[test]
    fn spatial_lines_are_model_space_wires() {
        let mut sk = Sketch::new("Spatial", 0);
        sk.add_plane(&(FRONT, [0.; 3]), "test", false);
        sk.spatial_lines.push((4, [0.01, 0.02, 0.03], [0.02, 0.02, 0.05]));
        let feature = crate::design::sketch_feature(&mut sk, 1, false);
        assert_eq!(feature["sketch"]["wires"][0], serde_json::json!({
            "id": "w5", "space": "component",
            "pts": [[10.0, 20.0, 30.0], [20.0, 20.0, 50.0]],
            "fit": [[10.0, 20.0, 30.0], [20.0, 20.0, 50.0]]
        }));
    }
}
