//! A pattern's counts, spacings and way, as its own record holds them (see
//! `sw2sc/patternread.py`): its dimensions D1 to D4, the frames those are drawn in and the lines
//! its record names.

use super::{f64_at, f64s, find_in, u32_at};
use serde_json::{json, Value};

const SKETCH_POINT_TOL_M: f64 = 1e-9;

/// A complete, axis-aligned 2D grid whose seed is at a corner. Directions point from the seed
/// toward the adjacent grid point, which is the convention used by the feature-pattern writer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SketchGrid {
    pub dir1: [f64; 2],
    pub count1: usize,
    pub spacing1_mm: f64,
    pub dir2: [f64; 2],
    pub count2: usize,
    pub spacing2_mm: f64,
}

fn near(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).hypot(a.1 - b.1) <= SKETCH_POINT_TOL_M
}

/// Distinct finite sketch points, collapsing the duplicate handles some point sketches store.
fn unique_points(points: &[(f64, f64)]) -> Option<Vec<(f64, f64)>> {
    let mut out = Vec::new();
    for &p in points {
        if !p.0.is_finite() || !p.1.is_finite() {
            return None;
        }
        if !out.iter().any(|&q| near(p, q)) {
            out.push(p);
        }
    }
    Some(out)
}

/// The sole distinct point of a one-point placement sketch. Ambiguous or empty sketches are not
/// a seed reference.
pub(super) fn sole_point(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    let points = unique_points(points)?;
    (points.len() == 1).then_some(points[0])
}

/// Reads a complete rectangular point set in sketch coordinates. The pattern command places
/// copies from its source along positive directions, so only a seed at a corner can be expressed
/// as one rectangular pattern. Irregular, incomplete, rotated, or interior-seed sets are unread.
pub(super) fn sketch_grid(points: &[(f64, f64)], seed: (f64, f64)) -> Option<SketchGrid> {
    let points = unique_points(points)?;
    let seed = points.iter().copied().find(|&p| near(p, seed))?;
    if points.len() < 4 {
        return None;
    }
    let mut xs: Vec<f64> = points.iter().map(|p| p.0).collect();
    let mut ys: Vec<f64> = points.iter().map(|p| p.1).collect();
    xs.sort_by(f64::total_cmp);
    ys.sort_by(f64::total_cmp);
    xs.dedup_by(|a, b| (*a - *b).abs() <= SKETCH_POINT_TOL_M);
    ys.dedup_by(|a, b| (*a - *b).abs() <= SKETCH_POINT_TOL_M);
    if xs.len() < 2 || ys.len() < 2 || xs.len().checked_mul(ys.len()) != Some(points.len()) {
        return None;
    }
    let spacing_x = xs[1] - xs[0];
    let spacing_y = ys[1] - ys[0];
    if spacing_x <= SKETCH_POINT_TOL_M || spacing_y <= SKETCH_POINT_TOL_M
        || xs.windows(2).any(|w| (w[1] - w[0] - spacing_x).abs() > SKETCH_POINT_TOL_M)
        || ys.windows(2).any(|w| (w[1] - w[0] - spacing_y).abs() > SKETCH_POINT_TOL_M)
        || xs.iter().any(|&x| ys.iter().any(|&y| !points.iter().any(|&p| near(p, (x, y)))))
    {
        return None;
    }
    let ix = xs.iter().position(|x| (*x - seed.0).abs() <= SKETCH_POINT_TOL_M)?;
    let iy = ys.iter().position(|y| (*y - seed.1).abs() <= SKETCH_POINT_TOL_M)?;
    let dir1 = if ix == 0 { [1.0, 0.0] } else if ix + 1 == xs.len() { [-1.0, 0.0] } else { return None };
    let dir2 = if iy == 0 { [0.0, 1.0] } else if iy + 1 == ys.len() { [0.0, -1.0] } else { return None };
    Some(SketchGrid {
        dir1,
        count1: xs.len(),
        spacing1_mm: spacing_x * 1000.0,
        dir2,
        count2: ys.len(),
        spacing2_mm: spacing_y * 1000.0,
    })
}

/// (value's place, end of its record) of this feature's own dimension `D<digit>`: a node tag, the
/// name, 8 flag bytes, `FF FF FF FF`, 4 zero bytes, an empty text (older files have none)
/// and 2 zero bytes.
fn dimension(b: &[u8], digit: u8, start: usize, end: usize) -> Option<(usize, usize)> {
    let key = |d: u8| [0xff, 0xfe, 0xff, 2, b'D', 0, d, 0];
    let mut at = find_in(b, &key(digit), start + 2, end);
    while let Some(k) = at {
        let p = k + 16;
        let heads: [&[u8]; 2] = [&[0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0xff, 0xfe, 0xff, 0, 0, 0], &[0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0]];
        let size = heads.iter().find(|h| b.get(p..p + h.len()) == Some(**h)).map(|h| h.len());
        if let Some(size) = size.filter(|size| b[k - 1] & 0x80 != 0 && p + size + 8 <= end) {
            let next = (b'1'..=b'9').filter_map(|d| find_in(b, &key(d), p, end)).min();
            return Some((p + size, next.unwrap_or(end)));
        }
        at = find_in(b, &key(digit), k + 1, end);
    }
    None
}

/// Renamed dimensions the part's records don't hold either (a Toolbox thread's `Advance` and
/// `Num_threads`): the count is the whole number where the other is shown with decimals.
pub(super) fn renamed_as_shown(shown: &[(String, String)]) -> Option<(u32, String)> {
    let [a, b] = shown else { return None };
    let count = |v: &str| v.parse::<u32>().ok().filter(|n| (2..10000).contains(n));
    let length = |v: &str| v.contains('.') && v.parse::<f64>().is_ok_and(|x| x > 0.0);
    match (count(&a.1), count(&b.1)) {
        (Some(n), None) if length(&b.1) => Some((n, b.1.clone())),
        (None, Some(n)) if length(&a.1) => Some((n, a.1.clone())),
        _ => None,
    }
}

/// The count and spacing (mm) of a linear pattern whose two dimensions were renamed in SolidWorks
/// (`Count`, `Pitch`): a file saved before 2015 keeps their records under those names in the
/// configuration's stream `c`, not as D1 and D3 in the pattern's record. `shown` is KeyWords'
/// two names and values. The count is the name a whole number is written under, the spacing the
/// name a length that shows as its value is; None unless that is one way round only.
pub(super) fn renamed_values(c: &[u8], shown: &[(String, String)]) -> Option<(u32, f64)> {
    let [a, b] = shown else { return None };
    // the eight bytes of each record of the name's value
    let values = |name: &str| {
        let mut key = vec![0xff, 0xfe, 0xff, u8::try_from(name.encode_utf16().count()).unwrap_or(0)];
        key.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
        let mut out = Vec::new();
        let mut at = find_in(c, &key, 0, c.len());
        while let Some(k) = at {
            let p = k + key.len() + 8;
            if c.get(p..p + 10) == Some(&[0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0][..]) && p + 18 <= c.len() {
                out.push(p + 10);
            }
            at = find_in(c, &key, k + 1, c.len());
        }
        out
    };
    let pair = |count: &(String, String), length: &(String, String)| {
        let n: u32 = count.1.parse().ok().filter(|n| (2..10000).contains(n))?;
        values(&count.0).iter().any(|&p| u32_at(c, p) == n).then_some(())?;
        let places = length.1.split_once('.').map_or(0, |(_, d)| d.len()) as i32;
        let want: f64 = length.1.parse().ok()?;
        let near = |v: f64| v > 0.0 && (v - want).abs() <= 0.5000001 * 10f64.powi(-places);
        let v = values(&length.0).iter().map(|&p| 1000.0 * f64_at(c, p)).find(|&v| near(v))?;
        Some((n, v))
    };
    match (pair(a, b), pair(b, a)) {
        (Some(x), None) | (None, Some(x)) => Some(x),
        _ => None,
    }
}

/// The values a pattern's own dimensions hold.
#[derive(Default, Debug, PartialEq)]
pub(super) struct Held {
    pub count1: Option<f64>,
    pub spacing1: Option<f64>,
    pub count2: Option<f64>,
    pub spacing2: Option<f64>,
    pub angle: Option<f64>,
}

/// The counts, spacings (mm) or angle (degrees) the pattern's own dimensions hold: D1 the count,
/// D3 the spacing (linear) or D2 the angle (circular), D2 and D4 the second direction's.
/// KeyWords shows the same values rounded, and in some files doesn't list them.
pub(super) fn recorded_values(b: &[u8], start: usize, end: usize, kind: &str) -> Held {
    let count = |d| dimension(b, d, start, end).map(|(p, _)| u32_at(b, p)).filter(|n| (1..10000).contains(n)).map(f64::from);
    let real = |d, scale: f64, most: f64| dimension(b, d, start, end).map(|(p, _)| f64_at(b, p) * scale).filter(|&v| 1e-6 < v && v <= most);
    if kind == "circular" {
        // (older files keep the angle as D3, with no D2)
        let angle = |d| real(d, 180.0 / std::f64::consts::PI, 360.0 + 1e-9);
        return Held { count1: count(b'1'), angle: angle(b'2').or_else(|| angle(b'3')), ..Default::default() };
    }
    Held { count1: count(b'1'), spacing1: real(b'3', 1000.0, 1e6), count2: count(b'2'), spacing2: real(b'4', 1000.0, 1e6), angle: None }
}

type V3 = [f64; 3];

fn dot(a: &V3, b: &V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The frame a shown dimension is drawn in: its axes and origin (mm) in the part.
///
/// Stored as `01 00`, whether a rotation follows (u8), the rotation (9 doubles, by rows), the
/// translation t (3 doubles, metres), the scale 1 and `00 00 00 01` (`00 00 00 00` or `02` in older files). A point of the frame is at
/// R(q - t) in the part, so the axes are R's columns and the origin is -R t.
fn dimension_frame(b: &[u8], start: usize, end: usize) -> Option<([V3; 3], V3)> {
    let one = [0, 0, 0, 0, 0, 0, 0xf0, 0x3f, 0, 0, 0];
    let mut found = find_in(b, &one, start + 27, end);
    while let Some(at) = found {
        let t: V3 = f64s(b, at - 24);
        let turned = at >= start + 99 && b[at - 99..at - 96] == [1, 0, 1];
        let r: [f64; 9] = if turned { f64s(b, at - 96) } else { [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0] };
        if b.get(at + 11).is_some_and(|&x| x <= 2) && (turned || b[at - 27..at - 24] == [1, 0, 0]) && t.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 1e4) {
            let axes: [V3; 3] = std::array::from_fn(|k| std::array::from_fn(|i| r[3 * i + k] + 0.0));
            if (0..3).all(|i| (i..3).all(|j| (dot(&axes[i], &axes[j]) - f64::from(i == j)).abs() < 1e-9)) {
                let origin = std::array::from_fn(|i| -1000.0 * (0..3).fold(0.0, |s, k| s + r[3 * i + k] * t[k]) + 0.0);
                return Some((axes, origin));
            }
        }
        found = find_in(b, &one, at + 1, end);
    }
    None
}

/// The directions of the edges or axes the pattern's record names, in order: after `C7 CF FF FF`
/// twice, 4 zero bytes, the code 7000 and 16 bytes (8 in older files, whose dimensions have no
/// text), the length, a point and the direction.
fn reference_lines(b: &[u8], start: usize, end: usize, older: bool) -> Vec<V3> {
    let to = if older { 56 } else { 64 };
    let mark = [0xc7, 0xcf, 0xff, 0xff, 0xc7, 0xcf, 0xff, 0xff, 0, 0, 0, 0, 0x58, 0x1b, 0, 0];
    let mut out = Vec::new();
    let mut found = find_in(b, &mark, start, end);
    while let Some(at) = found {
        if at + to + 24 <= end {
            let d: V3 = f64s(b, at + to);
            if d.iter().all(|v| v.is_finite() && v.abs() < 2.0) && (dot(&d, &d).sqrt() - 1.0).abs() < 1e-9 {
                out.push(d);
            }
        }
        found = find_in(b, &mark, at + 1, end);
    }
    out
}

/// Which way a pattern's copies go, from its record. Each spacing dimension is drawn from the
/// feature copied towards its first copy, so its frame's x axis is that direction, with its sign;
/// the angle's is drawn about the pattern's axis. A frame is used only where it agrees with the
/// line the record names (or it names none that can be read).
pub(super) fn placement(b: &[u8], start: usize, end: usize, kind: &str, second: bool) -> Vec<(&'static str, Value)> {
    let frame = |digit| dimension(b, digit, start, end).and_then(|(p, stop)| dimension_frame(b, p, stop));
    let older = dimension(b, b'1', start, end).is_some_and(|(p, _)| b[p - 6..p - 3] != [0xff, 0xfe, 0xff]);
    let lines = reference_lines(b, start, end, older);
    let along = |v: &V3| lines.is_empty() || lines.iter().any(|d| (dot(v, d).abs() - 1.0).abs() < 1e-6);
    if kind == "circular" {
        return match frame(b'2').or_else(|| frame(b'3')) {
            Some((axes, origin)) if along(&axes[2]) => vec![("origin", json!(origin)), ("axis", json!(axes[2]))],
            _ => vec![],
        };
    }
    let mut out = Vec::new();
    for (key, digit) in [("dir1", b'3'), ("dir2", b'4')].into_iter().take(if second { 2 } else { 1 }) {
        match frame(digit) {
            Some((axes, _)) if along(&axes[0]) => out.push((key, json!(axes[0]))),
            _ => return vec![],
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sketch_pattern_requires_a_complete_grid_containing_a_corner_seed() {
        let seed = (-0.016, 0.03875);
        let points = [
            seed, seed, (0.016, 0.03875), (0.016, 0.03875),
            (0.016, 0.00695), (0.016, 0.00695), (-0.016, 0.00695), (-0.016, 0.00695),
        ];
        let grid = sketch_grid(&points, seed).unwrap();
        assert_eq!(grid.dir1, [1.0, 0.0]);
        assert_eq!(grid.count1, 2);
        assert!((grid.spacing1_mm - 32.0).abs() < 1e-9);
        assert_eq!(grid.dir2, [0.0, -1.0]);
        assert_eq!(grid.count2, 2);
        assert!((grid.spacing2_mm - 31.8).abs() < 1e-9);

        assert!(sketch_grid(&points[..6], seed).is_none()); // missing one grid location
        assert!(sketch_grid(&points, (0.0, 0.0)).is_none()); // no matching seed point
        let interior = [
            (-1.0, -1.0), (0.0, -1.0), (1.0, -1.0),
            (-1.0, 0.0), (0.0, 0.0), (1.0, 0.0),
            (-1.0, 1.0), (0.0, 1.0), (1.0, 1.0),
        ];
        assert!(sketch_grid(&interior, (0.0, 0.0)).is_none()); // no single positive grid from seed
    }

    #[test]
    fn renamed_dimensions_without_records_read_the_whole_number_as_the_count() {
        let dims = |a: &str, b: &str| vec![("Advance".to_string(), a.to_string()), ("Num_threads".to_string(), b.to_string())];
        assert_eq!(renamed_as_shown(&dims("0.4", "19")), Some((19, "0.4".into())));
        assert_eq!(renamed_as_shown(&dims("4", "19")), None);
    }

    fn parameter(digit: u8, value: [u8; 8]) -> Vec<u8> {
        let mut b = vec![4, 0x80, 0xff, 0xfe, 0xff, 2, b'D', 0, digit, 0];
        b.extend([0, 0, 0, 0, 0, 0, 0, 0x40, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0xff, 0xfe, 0xff, 0, 0, 0]);
        b.extend(value);
        b
    }

    fn frame(rows: Option<[f64; 9]>, t: V3) -> Vec<u8> {
        let mut b = vec![1, 0, u8::from(rows.is_some())];
        b.extend(rows.into_iter().flatten().chain(t).chain([1.0]).flat_map(f64::to_le_bytes));
        b.extend([0, 0, 0, 1, 0, 1, 0, 0, 0]);
        b
    }

    fn line(d: V3) -> Vec<u8> {
        let mut b = vec![0xc7, 0xcf, 0xff, 0xff, 0xc7, 0xcf, 0xff, 0xff, 0, 0, 0, 0, 0x58, 0x1b, 0, 0];
        b.extend([0; 16]);
        b.extend([0.1, 0.0, 0.0, 0.0].into_iter().chain(d).flat_map(f64::to_le_bytes));
        b
    }

    /// Two rows: the first against the edge it names, the second along +x with no rotation stored.
    fn rows() -> Vec<u8> {
        let mut b = vec![0; 40];
        b.extend(parameter(b'1', [3, 0, 0, 0, 0, 0, 0, 0xb5]));
        b.extend(parameter(b'3', 0.0508f64.to_le_bytes()));
        b.extend(frame(Some([0.0, 0.0, -1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0]), [0.1, -0.003, 0.05]));
        b.extend(parameter(b'2', [2, 0, 0, 0, 0, 0, 0, 0xb6]));
        b.extend(parameter(b'4', 0.01905f64.to_le_bytes()));
        b.extend(frame(None, [0.05, -0.003, 0.1]));
        b.extend(line([0.0, 0.0, -1.0]));
        b.extend(line([1.0, 0.0, 0.0]));
        b.extend([0; 40]);
        b
    }

    #[test]
    fn a_grid_reads_its_values_and_signed_ways() {
        let b = rows();
        let h = recorded_values(&b, 0, b.len(), "linear");
        assert_eq!((h.count1, h.spacing1, h.count2, h.spacing2), (Some(3.0), Some(50.8), Some(2.0), Some(19.05)));
        let p = placement(&b, 0, b.len(), "linear", true);
        assert_eq!(p, vec![("dir1", json!([0.0, 0.0, 1.0])), ("dir2", json!([1.0, 0.0, 0.0]))]);
        // the next feature's dimensions are not this one's
        assert_eq!(recorded_values(&b, 0, 40, "linear"), Held::default());
    }

    #[test]
    fn an_older_files_dimensions_have_no_text_before_their_value() {
        let mut b = rows();
        let text = [0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0xff, 0xfe, 0xff, 0];
        while let Some(at) = b.windows(12).position(|w| w == text) {
            b.drain(at + 8..at + 12);
        }
        // (nor are there more than 8 bytes before the length of a line it names)
        let mark = [0xc7, 0xcf, 0xff, 0xff, 0xc7, 0xcf, 0xff, 0xff];
        let marks: Vec<usize> = (0..b.len() - 8).filter(|&k| b[k..k + 8] == mark).collect();
        for at in marks.into_iter().rev() {
            b.drain(at + 16..at + 24);
        }
        let h = recorded_values(&b, 0, b.len(), "linear");
        assert_eq!((h.count1, h.spacing1, h.count2, h.spacing2), (Some(3.0), Some(50.8), Some(2.0), Some(19.05)));
        assert_eq!(placement(&b, 0, b.len(), "linear", true), vec![("dir1", json!([0.0, 0.0, 1.0])), ("dir2", json!([1.0, 0.0, 0.0]))]);
    }

    #[test]
    fn a_frame_across_the_line_named_is_not_used() {
        let mut b = rows();
        let at = b.windows(8).position(|w| w == [0xc7, 0xcf, 0xff, 0xff, 0xc7, 0xcf, 0xff, 0xff]).unwrap();
        b[at + 64..at + 88].copy_from_slice(&[0.0f64, 1.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
        assert!(placement(&b, 0, b.len(), "linear", true).is_empty());
    }

    #[test]
    fn a_circular_patterns_axis_is_the_normal_of_its_angles_frame() {
        let mut b = vec![0; 40];
        b.extend(parameter(b'1', [3, 0, 0, 0, 0, 0, 0, 1]));
        b.extend(parameter(b'2', std::f64::consts::FRAC_PI_4.to_le_bytes()));
        b.extend(frame(Some([1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0]), [-0.0508, 0.0127, -0.003]));
        let h = recorded_values(&b, 0, b.len(), "circular");
        assert_eq!((h.count1, h.angle), (Some(3.0), Some(45.0)));
        assert_eq!(placement(&b, 0, b.len(), "circular", false), vec![("origin", json!([50.8, 3.0, 12.7])), ("axis", json!([0.0, 1.0, 0.0]))]);
    }
}
