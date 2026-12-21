//! Interpolating cubic splines in sketch records.
//!
//! A spline handle names a consecutive list of located point records. Its
//! interpolation uses chord length parameters and a not-a-knot cubic. Keep
//! the original endpoints shared with adjacent curves when writing the model.

use super::sketch::{entities, Ent, Tags};
use super::{find_in, u16_at, Sketch};

/// Read only the handle layout whose complete point references can be checked.
pub fn read(b: &[u8], tags: &Tags, sk: &mut Sketch, s: usize, e: usize) {
    const INLINE: &[u8] = b"\x04\x00\xff\xff\x01\x00\x11\x00modifSplineList_c";
    let e = e.min(b.len());
    let inline = find_in(b, INLINE, s, e).is_some();
    let tagged = tags.iter().any(|(tag, name)| {
        if name != "modifSplineList_c" || *tag > u16::MAX as u32 { return false; }
        let [lo, hi] = (*tag as u16).to_le_bytes();
        find_in(b, &[4, 0, lo, hi], s, e).is_some()
    });
    if !inline && !tagged { return; }
    let ents = entities(b, s, e);
    let points: Vec<_> = ents.iter().filter_map(|ent| match ent {
        Ent::P(id, x, y, located) => Some((*id, *x, *y, *located)),
        _ => None,
    }).collect();
    let mut spline_tags: std::collections::HashSet<u32> = tags.iter()
        .filter_map(|(t, name)| (name == "modifSplineList_c").then_some(*t)).collect();
    let mut end = None;
    let mut result = Vec::new();
    for ent in &ents {
        let Ent::S(id, a, c, flag, tail) = ent else { continue };
        let (a, c) = (*a as usize, *c as usize);
        if *id == u32::MAX || *flag != 1 || c < a || c >= points.len() || !(4..=256).contains(&(c-a+1)) || tail[0] != 4 {
            continue;
        }
        let count = c-a+1;
        let is_inline = tail[1] == u16::MAX && tail[2] == 1 && tail[3] == 17
            && find_in(b, INLINE, s, e).is_some();
        // Inline class declarations differ from subsequent references. The
        // first reference immediately following its endpoint establishes the
        // class tag only after every point reference has been validated.
        let mut valid = false;
        if is_inline {
            let mut pos = s;
            while let Some(k) = find_in(b, INLINE, pos, e) {
                let p = k + INLINE.len();
                if p + 2 + count*12 <= e && u16_at(b, p) as usize == count {
                    let tag = u16_at(b, p+2);
                    if (0..count).all(|i| {
                        let j = p+2+i*12;
                        u16_at(b, j) == tag && u16_at(b, j+2) as usize == a+i
                            && b[j+4..j+8] == [0xff; 4] && b[j+8..j+12] == [0; 4]
                    }) { valid = true; break; }
                }
                pos = k+1;
            }
        }
        if !is_inline && tail[1] >= 0x8000 && tail[2] as usize == count && tail[4] as usize == a && tail[5] == u16::MAX {
            let mut prefix = Vec::new();
            for word in [4, tail[1], tail[2], tail[3]] { prefix.extend(word.to_le_bytes()); }
            let mut pos = s;
            while let Some(k) = find_in(b, &prefix, pos, e) {
                let len = 6 + count * 12;
                if k + len <= e && (0..count).all(|i| {
                    let j = k + 6 + i*12;
                    u16_at(b, j) == tail[3] && u16_at(b, j+2) as usize == a+i
                        && b[j+4..j+8] == [0xff; 4] && b[j+8..j+12] == [0; 4]
                }) {
                    valid = spline_tags.contains(&(tail[1] as u32)) || (inline && end == Some(a));
                    if valid { spline_tags.insert(tail[1] as u32); }
                    break;
                }
                pos = k+1;
            }
        }
        if !valid { continue; }
        let group = &points[a..=c];
        if group.iter().any(|&(pid, x, y, located)| !located || pid == u32::MAX
            || !sk.points.get(&pid).is_some_and(|&(u,v)| (u-x).hypot(v-y) < 1e-12)) {
            continue;
        }
        let ids: Vec<_> = group.iter().map(|p| p.0).collect();
        let coords: Vec<_> = ids.iter().map(|id| sk.points[id]).collect();
        if cubic(&coords).is_none() { continue; }
        end = Some(c);
        result.push(ids);
    }
    sk.splines = result;
}

/// Return cubic control points and the full knot vector for the interpolant.
/// Reject non-finite, repeated, or numerically singular input.
pub fn cubic(q: &[(f64, f64)]) -> Option<(Vec<(f64, f64)>, Vec<f64>)> {
    let n = q.len();
    if !(4..=256).contains(&n) || q.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) { return None; }
    let mut t = vec![0.0; n];
    for i in 1..n {
        let d = (q[i].0-q[i-1].0).hypot(q[i].1-q[i-1].1);
        if !d.is_finite() || d <= 1e-14 { return None; }
        t[i] = t[i-1]+d;
    }
    let total = t[n-1];
    if !total.is_finite() { return None; }
    for v in &mut t { *v /= total; }
    if t.windows(2).any(|v| v[1]-v[0] <= 1e-14) { return None; }
    let mut knots = vec![0.0; 4];
    knots.extend_from_slice(&t[2..n-2]);
    knots.extend([1.0; 4]);
    let mut a = vec![vec![0.0; n]; n];
    for (i, &u) in t.iter().enumerate() {
        let span = if i == n-1 { n-1 } else {
            (3..n).find(|&k| knots[k] <= u && u < knots[k+1])?
        };
        let mut basis = [0.0; 4];
        let mut left = [0.0; 4];
        let mut right = [0.0; 4];
        basis[0] = 1.0;
        for j in 1..=3 {
            left[j] = u-knots[span+1-j];
            right[j] = knots[span+j]-u;
            let mut saved = 0.0;
            for r in 0..j {
                let den = right[r+1]+left[j-r];
                if den == 0.0 { return None; }
                let tmp = basis[r]/den;
                basis[r] = saved+right[r+1]*tmp;
                saved = left[j-r]*tmp;
            }
            basis[j] = saved;
        }
        a[i][span-3..=span].copy_from_slice(&basis);
    }
    let mut rhs = q.to_vec();
    // The collocation matrix is banded and totally positive. Reject an
    // unexpected zero pivot instead of manufacturing a different curve.
    for i in 0..n {
        let pivot = a[i][i];
        if !pivot.is_finite() || pivot.abs() < 1e-14 { return None; }
        for k in i+1..(i+4).min(n) {
            let f = a[k][i]/pivot;
            if f == 0.0 { continue; }
            for j in i+1..(i+4).min(n) { a[k][j] -= f*a[i][j]; }
            a[k][i] = 0.0;
            rhs[k].0 -= f*rhs[i].0;
            rhs[k].1 -= f*rhs[i].1;
        }
    }
    for i in (0..n).rev() {
        for j in i+1..(i+4).min(n) {
            rhs[i].0 -= a[i][j]*rhs[j].0;
            rhs[i].1 -= a[i][j]*rhs[j].1;
        }
        rhs[i].0 /= a[i][i];
        rhs[i].1 /= a[i][i];
    }
    if rhs.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) { return None; }
    rhs[0] = q[0];
    rhs[n-1] = q[n-1];
    Some((rhs, knots))
}

#[cfg(test)]
mod tests {
    use super::cubic;

    #[test]
    fn interpolant_uses_shared_endpoints_and_not_a_knot() {
        let q = [(0.0,0.0),(1.0,2.0),(3.0,1.0),(4.0,3.0),(6.0,0.0)];
        let (c,k) = cubic(&q).unwrap();
        assert_eq!(c[0], q[0]); assert_eq!(c[4], q[4]);
        assert_eq!(&k[..4], &[0.0;4]); assert_eq!(&k[5..], &[1.0;4]);
        assert!((k[4] - ((5.0f64).sqrt()+(5.0f64).sqrt()) /
            ((5.0f64).sqrt()*2.0+(5.0f64).sqrt()+(13.0f64).sqrt())).abs() < 1e-12);
        assert!(cubic(&[(0.0,0.0);4]).is_none());
        assert!(cubic(&[(0.0,0.0),(1.0,0.0),(f64::NAN,0.0),(2.0,0.0)]).is_none());
    }
}
