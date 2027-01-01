//! Splines in sketch records. Python's `sw2sc.splines`.
//!
//! A spline's record names the places of its points and stores its curve after them. Where that does
//! not read, a list of consecutive points is drawn as a chord-length not-a-knot cubic. Keep the
//! original endpoints shared with adjacent curves when writing the model.
use std::collections::{BTreeSet, HashMap, HashSet};

use super::sketch::{entities_numbered, Ent, Tags};
use super::{f64_at, find_in, u16_at, u32_at, Sketch};

const NAMED: &[u8] = b"\xff\xff\x01\x00\x11\x00modifSplineList_c";
/// How far (m) a stored curve's ends can be from the points it is drawn through.
const NEAR: f64 = 1e-9;

type P = (f64, f64);
/// A spline's degree, its knots from 0 to 1 and its poles.
pub type Curve = (usize, Vec<f64>, Vec<P>);

fn dist(a: P, b: P) -> f64 { (a.0 - b.0).hypot(a.1 - b.1) }

/// Whether a curve record's six u16 are a spline's: where an arc has its centre, a spline has its
/// order and the class of its list, declared or by number.
pub fn is_record(tail: &[u16; 6]) -> bool {
    tail[1..4] == [0xFFFF, 1, 17] || (0x8000..0xFFFE).contains(&tail[1]) && tail[3] >= 0x8000 && tail[5] == 0xFFFF
}

/// A spline list: its order, the places of its points, the offset after it, whether its class is sure.
type List = (u16, Vec<usize>, usize, bool);

fn lists(b: &[u8], s: usize, e: usize, tags: &Tags) -> Vec<List> {
    let places = |p: usize, n: usize| -> Option<Vec<usize>> {
        if !(2..=256).contains(&n) || p + 12 * n > b.len() || u16_at(b, p) < 0x8000 { return None; }
        (0..n).map(|i| {
            let j = p + 12 * i;
            (u16_at(b, j) == u16_at(b, p) && b[j + 4..j + 8] == [0xff; 4] && b[j + 8..j + 12] == [0; 4]).then(|| u16_at(b, j + 2) as usize)
        }).collect()
    };
    let known: HashSet<u32> = tags.iter().filter(|(_, name)| *name == "modifSplineList_c").map(|(t, _)| *t).collect();
    let mut out: Vec<List> = Vec::new();
    let mut at = find_in(b, NAMED, s, e);
    let named = at.is_some();
    while let Some(k) = at {
        let p = k + NAMED.len();
        if k >= 2 && p + 2 <= b.len() {
            let n = u16_at(b, p) as usize;
            if let Some(refs) = places(p + 2, n) {
                out.push((u16_at(b, k - 2), refs, p + 2 + 12 * n, true));
            }
        }
        at = find_in(b, NAMED, k + 1, e);
    }
    for k in s + 2..e.min(b.len().saturating_sub(6)) {
        if b[k + 1] < 0x80 || b[k - 1] != 0 || !(2..=6).contains(&b[k - 2]) || b[k + 5] < 0x80 { continue; }
        let (tag, n) = (u16_at(b, k), u16_at(b, k + 2) as usize);
        if tag >= 0xFFFE { continue; }
        if let Some(refs) = places(k + 4, n) {
            // (a class number the file does not give is taken only for a list whose own curve reads)
            out.push((b[k - 2] as u16, refs, k + 4 + 12 * n, named || known.contains(&(tag as u32))));
        }
    }
    out
}

/// The curve stored after a spline's list that ends at p, where it runs from `first` to `last`: 86
/// bytes on, a u32 count of knots, the knots, a u32 count of poles and x, y, z of each in the sketch,
/// in metres. A closed curve's knots run past both ends.
fn stored(b: &[u8], p: usize, order: usize, first: P, last: P) -> Option<Curve> {
    let p = p + 86;
    if !(2..=6).contains(&order) || p + 4 > b.len() { return None; }
    let count = u32_at(b, p) as usize;
    let n = count.checked_sub(order)?;
    if !(order..=1024).contains(&n) || p + 8 + 8 * count + 24 * n > b.len() { return None; }
    let knots: Vec<f64> = (0..count).map(|i| f64_at(b, p + 4 + 8 * i)).collect();
    let p = p + 4 + 8 * count;
    if u32_at(b, p) as usize != n { return None; }
    let poles: Vec<[f64; 3]> = (0..n).map(|i| [0, 8, 16].map(|o| f64_at(b, p + 4 + 24 * i + o))).collect();
    if knots.iter().chain(poles.iter().flatten()).any(|v| !v.is_finite()) || poles.iter().any(|q| q[2].abs() > NEAR)
        || knots.windows(2).any(|w| w[0] > w[1]) || knots[n] - knots[order - 1] < 1e-9 { return None; }
    let (degree, knots, mut poles) = clamped(order - 1, &knots, &poles.iter().map(|q| (q[0], q[1])).collect::<Vec<_>>())?;
    let end = poles.len() - 1;
    if dist(poles[0], first) > NEAR || dist(poles[end], last) > NEAR { return None; }
    (poles[0], poles[end]) = (first, last);
    Some((degree, knots, poles))
}

/// The curve's polar form on the piece from knot m, at `at` (one place for each degree).
fn polar(degree: usize, knots: &[f64], poles: &[P], m: usize, at: &[f64]) -> P {
    let mut d = poles[m - degree..=m].to_vec();
    for r in 1..=degree {
        for k in (r..=degree).rev() {
            let (u, v) = (knots[k + m - degree], knots[k + 1 + m - r]);
            let a = (at[r - 1] - u) / (v - u);
            d[k] = ((1.0 - a) * d[k - 1].0 + a * d[k].0, (1.0 - a) * d[k - 1].1 + a * d[k].1);
        }
    }
    d[degree]
}

/// The same curve with its knots from 0 to 1 and `degree` + 1 of them at each end.
fn clamped(degree: usize, knots: &[f64], poles: &[P]) -> Option<Curve> {
    let n = poles.len();
    let (lo, hi) = (knots[degree], knots[n]);
    let mut at = vec![lo; degree + 1];
    at.extend(knots.iter().copied().filter(|k| lo < *k && *k < hi));
    at.extend(vec![hi; degree + 1]);
    let out = (0..at.len() - degree - 1).map(|i| {
        // a pole is the curve's polar form at the knots inside its support, on any piece there
        let j = (i..=i + degree).find(|&j| at[j] < at[j + 1])?;
        let m = (degree..n).find(|&m| knots[m] <= at[j] && at[j] < knots[m + 1])?;
        Some(polar(degree, knots, poles, m, &at[i + 1..=i + degree]))
    }).collect::<Option<Vec<_>>>()?;
    Some((degree, at.iter().map(|k| (k - lo) / (hi - lo)).collect(), out))
}

/// The curve of the sketch's spline n.
pub fn curve(sk: &Sketch, n: usize) -> Option<Curve> {
    if let Some(Some(c)) = sk.spline_curves.get(n) { return Some(c.clone()); }
    let q = sk.splines[n].iter().map(|id| sk.points.get(id).copied()).collect::<Option<Vec<_>>>()?;
    cubic(&q).map(|(poles, knots)| (3, knots, poles))
}

/// Whether spline n is a closed cubic through its points, smooth where it closes too (SolidCraft's
/// periodic fit spline, which the points then drive): the stored curve runs where that one does.
pub fn closed_fit(sk: &Sketch, n: usize) -> bool {
    let Some(q) = sk.splines[n].iter().map(|id| sk.points.get(id).copied()).collect::<Option<Vec<P>>>() else { return false };
    let Some(Some((degree, knots, poles))) = sk.spline_curves.get(n) else { return false };
    let m = q.len().saturating_sub(1);
    if m < 3 || dist(q[0], q[m]) > NEAR { return false; }
    let h: Vec<f64> = (0..m).map(|i| dist(q[i], q[i + 1])).collect();
    if h.iter().any(|h| *h <= NEAR) { return false; }
    let total: f64 = h.iter().sum();
    // the slopes at the points: a cyclic system, one row for each
    let mut a = vec![vec![0.0; m + 2]; m];
    for i in 0..m {
        let (before, after, from, to) = (h[(i + m - 1) % m], h[i], q[(i + m - 1) % m], q[i + 1]);
        a[i][(i + m - 1) % m] += after;
        a[i][i] += 2.0 * (before + after);
        a[i][(i + 1) % m] += before;
        a[i][m] = 3.0 * (after / before * (q[i].0 - from.0) + before / after * (to.0 - q[i].0));
        a[i][m + 1] = 3.0 * (after / before * (q[i].1 - from.1) + before / after * (to.1 - q[i].1));
    }
    for i in 0..m {
        for k in i + 1..m {
            let f = a[k][i] / a[i][i];
            for j in i..m + 2 { a[k][j] -= f * a[i][j]; }
        }
    }
    let mut d = vec![(0.0, 0.0); m];
    for i in (0..m).rev() {
        let rest = (i + 1..m).fold((a[i][m], a[i][m + 1]), |r, j| (r.0 - a[i][j] * d[j].0, r.1 - a[i][j] * d[j].1));
        d[i] = (rest.0 / a[i][i], rest.1 / a[i][i]);
    }
    let mut start = 0.0;
    (0..m).all(|i| {
        let from = start;
        start += h[i];
        (1..8).all(|k| {
            let s = k as f64 / 8.0;
            let (s2, s3) = (s * s, s * s * s);
            let w = [2.0 * s3 - 3.0 * s2 + 1.0, (s3 - 2.0 * s2 + s) * h[i], -2.0 * s3 + 3.0 * s2, (s3 - s2) * h[i]];
            let v = [q[i], d[i], q[i + 1], d[(i + 1) % m]];
            let here = (0..4).fold((0.0, 0.0), |p, j| (p.0 + w[j] * v[j].0, p.1 + w[j] * v[j].1));
            let u = (from + s * h[i]) / total;
            (*degree..poles.len()).find(|&k| knots[k] <= u && u < knots[k + 1])
                .is_some_and(|k| dist(here, polar(*degree, knots, poles, k, &vec![u; *degree])) < 1e-8)
        })
    })
}

/// Places along spline n from its first end to its last, empty where it is not known.
pub fn outline(sk: &Sketch, n: usize) -> Vec<P> {
    const STEPS: usize = 32;
    let Some(q) = sk.splines[n].iter().map(|id| sk.points.get(id).copied()).collect::<Option<Vec<_>>>() else { return Vec::new() };
    let Some(Some((degree, knots, poles))) = sk.spline_curves.get(n) else { return if q.len() >= 4 { q } else { Vec::new() } };
    (0..=STEPS).map(|i| {
        let u = i as f64 / STEPS as f64;
        match (*degree..poles.len()).find(|&m| knots[m] <= u && u < knots[m + 1]) {
            Some(m) => polar(*degree, knots, poles, m, &vec![u; *degree]),
            None => poles[poles.len() - 1],
        }
    }).collect()
}

/// Read each spline whose point references can be checked.
pub fn read(b: &[u8], tags: &Tags, sk: &mut Sketch, s: usize, e: usize) {
    let e = e.min(b.len());
    let lists = lists(b, s, e, tags);
    if lists.is_empty() { return; }
    let ents = entities_numbered(b, s, e).0;
    let points: Vec<_> = ents.iter().filter_map(|ent| match ent {
        Ent::P(id, x, y, located) => Some((*id, *x, *y, *located)),
        _ => None,
    }).collect();
    let mut used = BTreeSet::new();
    (sk.splines, sk.spline_curves, sk.construction_splines) = Default::default();
    for ent in &ents {
        let Ent::S(id, a, c, flag, tail) = ent else { continue };
        let (a, c) = (*a as usize, *c as usize);
        if *id == u32::MAX || *flag > 1 || !is_record(tail) { continue; }
        for (k, (order, refs, end, sure)) in lists.iter().enumerate() {
            if used.contains(&k) || *order != tail[0] || refs[0] != a || refs[refs.len() - 1] != c
                || refs.iter().any(|n| *n >= points.len()) || tail[1] != 0xFFFF && tail[2] as usize != refs.len() { continue; }
            if refs.iter().map(|n| points[*n]).any(|(pid, x, y, located)| !located || pid == u32::MAX
                || !sk.points.get(&pid).is_some_and(|q| dist(*q, (x, y)) < 1e-12)) { continue; }
            let ids: Vec<u32> = refs.iter().map(|n| points[*n].0).collect();
            let q: Vec<P> = ids.iter().map(|id| sk.points[id]).collect();
            let got = stored(b, *end, *order as usize, q[0], q[q.len() - 1]);
            if got.is_none() && !(*sure && *order == 4 && refs.iter().enumerate().all(|(i, n)| *n == a + i) && cubic(&q).is_some()) { continue; }
            used.insert(k);
            if *flag == 0 { sk.construction_splines.insert(sk.splines.len()); }
            sk.splines.push(ids);
            sk.spline_curves.push(got);
            break;
        }
    }
    if !sk.splines.is_empty() { not_round(sk, &ents, &points); }
}

/// Leave out what a spline's own points were read as where their class was not known: a circle
/// through one end of it, or an arc or a line between its ends, that no curve record draws.
fn not_round(sk: &mut Sketch, ents: &[Ent], points: &[(u32, f64, f64, bool)]) {
    let near = |p: P, q: P| dist(p, q) < 1e-7;
    let at = |n: u16| points.get(n as usize).filter(|x| x.3).map(|x| (x.1, x.2));
    let drawn: Vec<(Option<P>, Option<P>, Option<P>, bool)> = ents.iter().filter_map(|x| match x {
        Ent::S(_, a, c, _, tail) | Ent::E(a, c, tail) if !is_record(tail) => {
            let round = tail[1] == 0xFFFE;
            Some((at(*a), at(*c), if round { at(tail[0]) } else { None }, round))
        }
        _ => None,
    }).collect();
    let p = &sk.points;
    let ends: Vec<(P, P)> = sk.splines.iter().map(|f| (p[&f[0]], p[&f[f.len() - 1]])).collect();
    let both = |a: P, c: P, u: P, v: P| near(a, u) && near(c, v) || near(a, v) && near(c, u);
    let joins = |a: P, c: P| ends.iter().any(|(u, v)| both(a, c, *u, *v));
    let same = |d: &(Option<P>, Option<P>, Option<P>, bool), a: P, c: P| matches!((d.0, d.1), (Some(u), Some(v)) if both(a, c, u, v));
    let about = |d: &(Option<P>, Option<P>, Option<P>, bool), m: P| d.3 && d.2.is_some_and(|q| near(q, m));
    let mut gone: HashSet<String> = HashSet::new();
    for (n, (m, r)) in sk.circles.iter().enumerate() {
        let m = p[m];
        let on = |q: P| (dist(m, q) - r).abs() < 1e-7;
        if ends.iter().any(|(u, v)| on(*u) || on(*v)) && !drawn.iter().any(|d| about(d, m) && d.0.is_some_and(|q| (dist(q, d.2.unwrap()) - r).abs() < 1e-7)) {
            gone.insert(format!("c{}", n + 1));
        }
    }
    for (n, (a, c, m)) in sk.arcs.iter().enumerate() {
        let (a, c, m) = (p[a], p[c], p[m]);
        if joins(a, c) && !drawn.iter().any(|d| about(d, m) && same(d, a, c)) { gone.insert(format!("a{}", n + 1)); }
    }
    for (n, (a, c)) in sk.lines.iter().enumerate() {
        let (a, c) = (p[a], p[c]);
        if joins(a, c) && !drawn.iter().any(|d| !d.3 && same(d, a, c)) { gone.insert(format!("l{}", n + 1)); }
    }
    drop_curves(sk, &gone);
}

/// The sketch without these curves, the others numbered on.
fn drop_curves(sk: &mut Sketch, gone: &HashSet<String>) {
    if gone.is_empty() { return; }
    let left = |kind: char, count: usize| -> Vec<usize> { (0..count).filter(|n| !gone.contains(&format!("{kind}{}", n + 1))).collect() };
    let (l, a, c) = (left('l', sk.lines.len()), left('a', sk.arcs.len()), left('c', sk.circles.len()));
    let mut name: HashMap<String, String> = HashMap::new();
    for (kind, kept) in [('l', &l), ('a', &a), ('c', &c)] {
        name.extend(kept.iter().enumerate().map(|(new, n)| (format!("{kind}{}", n + 1), format!("{kind}{}", new + 1))));
    }
    let set = |kept: &[usize], x: &BTreeSet<usize>| -> BTreeSet<usize> { kept.iter().enumerate().filter(|(_, n)| x.contains(n)).map(|(new, _)| new).collect() };
    sk.lines = l.iter().map(|&n| sk.lines[n]).collect();
    sk.arcs = a.iter().map(|&n| sk.arcs[n]).collect();
    sk.circles = c.iter().map(|&n| sk.circles[n]).collect();
    sk.construction = set(&l, &sk.construction);
    sk.construction_arcs = set(&a, &sk.construction_arcs);
    sk.arc_construction = set(&a, &sk.arc_construction);
    sk.long_arcs = set(&a, &sk.long_arcs);
    sk.construction_circles = set(&c, &sk.construction_circles);
    sk.arc_starts = a.iter().enumerate().filter_map(|(new, n)| Some((new, *sk.arc_starts.get(n)?))).collect();
    sk.alt_centres = a.iter().enumerate().filter_map(|(new, n)| Some((new, *sk.alt_centres.get(n)?))).collect();
    sk.curve_of = sk.curve_of.iter().filter_map(|(k, v)| Some((k.clone(), name.get(v)?.clone()))).collect();
}

/// The cubic through lettering's stored samples: chord length parameters and no curvature at the
/// ends, as the saved solids' edges have it.
pub fn natural(q: &[P]) -> Option<(Vec<P>, Vec<f64>)> {
    let n = q.len();
    if !(3..=256).contains(&n) { return None; }
    let mut t = vec![0.0; n];
    for i in 1..n {
        let d = dist(q[i], q[i - 1]);
        if !d.is_finite() || d <= 1e-14 { return None; }
        t[i] = t[i - 1] + d;
    }
    let total = t[n - 1];
    for v in &mut t { *v /= total; }
    let mut knots = vec![0.0; 4];
    knots.extend_from_slice(&t[1..n - 1]);
    knots.extend([1.0; 4]);
    let m = n + 2;
    // one row per sample, and no curvature at either end
    let mut a = vec![vec![0.0; m + 2]; m];
    for (i, &u) in t.iter().enumerate() {
        let span = if i == n - 1 { m - 1 } else { i + 3 };
        let mut basis = [1.0, 0.0, 0.0, 0.0];
        for j in 1..=3 {
            let mut saved = 0.0;
            for r in 0..j {
                let (right, left) = (knots[span + r + 1] - u, u - knots[span + r + 1 - j]);
                let tmp = basis[r] / (right + left);
                basis[r] = saved + right * tmp;
                saved = left * tmp;
            }
            basis[j] = saved;
        }
        let row = &mut a[if i == 0 { 0 } else if i == n - 1 { m - 1 } else { i + 1 }];
        row[span - 3..=span].copy_from_slice(&basis);
        (row[m], row[m + 1]) = q[i];
    }
    let (first, second) = (knots[4], knots[5]);
    a[1][0] = 1.0 / first;
    a[1][1] = -1.0 / first - 1.0 / second;
    a[1][2] = 1.0 / second;
    let (last, before) = (1.0 - knots[m - 1], 1.0 - knots[m - 2]);
    a[m - 2][m - 1] = 1.0 / last;
    a[m - 2][m - 2] = -1.0 / last - 1.0 / before;
    a[m - 2][m - 3] = 1.0 / before;
    for c in 0..m {
        let p = (c..m.min(c + 5)).max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs()))?;
        a.swap(c, p);
        if a[c][c].abs() < 1e-12 { return None; }
        let pivot = a[c].clone();
        for row in a.iter_mut().take(m.min(c + 5)).skip(c + 1) {
            let f = row[c] / pivot[c];
            if f == 0.0 { continue; }
            for (x, y) in row.iter_mut().zip(&pivot).skip(c) { *x -= f * y; }
        }
    }
    let mut poles = vec![(0.0, 0.0); m];
    for i in (0..m).rev() {
        let (mut x, mut y) = (a[i][m], a[i][m + 1]);
        for j in i + 1..m {
            x -= a[i][j] * poles[j].0;
            y -= a[i][j] * poles[j].1;
        }
        poles[i] = (x / a[i][i], y / a[i][i]);
    }
    poles[0] = q[0];
    poles[m - 1] = q[n - 1];
    Some((poles, knots))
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
    #[test]
    fn lettering_cubic_goes_through_its_samples_without_end_curvature() {
        let q = [(0.0, 0.0), (1.0, 2.0), (3.0, 3.0), (6.0, 2.0), (7.0, 0.0)];
        let (poles, knots) = super::natural(&q).unwrap();
        assert_eq!((poles.len(), knots.len()), (7, 11));
        for (i, &u) in knots[3..8].iter().enumerate() {
            let k = (3..7).rev().find(|&k| knots[k] <= u && knots[k] < knots[k + 1]).unwrap();
            let p = super::polar(3, &knots, &poles, k, &[u; 3]);
            assert!(super::dist(p, q[i]) < 1e-9);
        }
        let (a, b, c) = (poles[0], poles[1], poles[2]);
        assert!(((b.0 - a.0) / knots[4] - (c.0 - b.0) / knots[5]).abs() < 1e-9);
    }

    use super::*;

    #[test]
    fn a_closed_spline_smooth_where_it_closes_keeps_its_points() {
        let mut sk = Sketch::new("S", 0);
        for (id, x, y) in [(1, 1.0, 0.0), (2, 0.0, 1.0), (3, -1.0, 0.0), (4, 0.0, -1.0)] { sk.points.insert(id, (0.01 * x, 0.01 * y)); }
        sk.splines = vec![vec![1, 2, 3, 4, 1]];
        let poles = [(1.0, 0.0), (1.0, 0.5), (0.0, 1.5), (-1.5, 0.0), (0.0, -1.5), (1.0, -0.5), (1.0, 0.0)];
        let knots = vec![0.0, 0.0, 0.0, 0.0, 0.25, 0.5, 0.75, 1.0, 1.0, 1.0, 1.0];
        sk.spline_curves = vec![Some((3, knots.clone(), poles.iter().map(|p| (0.01 * p.0, 0.01 * p.1)).collect()))];
        assert!(closed_fit(&sk, 0));
        // another curve through the same points is left as its poles
        if let Some(Some(c)) = sk.spline_curves.get_mut(0) { c.2[2].1 += 0.001; }
        assert!(!closed_fit(&sk, 0));
    }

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

    /// A sketch buffer: a spline's list, its class by number, and the curve after it.
    fn list(order: u16, refs: &[u16], knots: &[f64], poles: &[P]) -> Vec<u8> {
        let mut b = vec![0; 4];
        for v in [order, 0x8002, refs.len() as u16] { b.extend(v.to_le_bytes()); }
        for r in refs {
            b.extend(0x8001u16.to_le_bytes()); b.extend(r.to_le_bytes());
            b.extend([0xff; 4]); b.extend([0; 4]);
        }
        b.extend([0; 86]);
        b.extend((knots.len() as u32).to_le_bytes());
        for k in knots { b.extend(k.to_le_bytes()); }
        b.extend((poles.len() as u32).to_le_bytes());
        for (x, y) in poles { for v in [*x, *y, 0.0] { b.extend(v.to_le_bytes()); } }
        b
    }

    const KNOTS: [f64; 6] = [2.0, 2.0, 2.0, 6.0, 6.0, 6.0];

    #[test]
    fn stored_curve_of_any_degree_and_points_out_of_order() {
        let poles = [(0.0, 0.0), (0.001, 0.002), (0.002, 0.0)];
        let b = list(3, &[0, 3, 2], &KNOTS, &poles);
        let got = lists(&b, 0, b.len(), &Tags::new());
        assert_eq!(got.len(), 1);
        let (order, refs, end, sure) = &got[0];
        assert_eq!((*order, refs.as_slice(), *sure), (3, &[0, 3, 2][..], false));
        let (degree, knots, out) = stored(&b, *end, 3, poles[0], poles[2]).unwrap();
        assert_eq!((degree, knots), (2, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]));
        assert!(dist(out[1], poles[1]) < 1e-15);
        // one whose curve does not run between its points is not taken
        assert!(stored(&b, *end, 3, poles[0], (0.003, 0.0)).is_none());
        assert!(is_record(&[3, 0x8002, 3, 0x8001, 0, 0xFFFF]) && is_record(&[4, 0xFFFF, 1, 17, 0, 0]));
        assert!(!is_record(&[0, 0xFFFE, 0xFFFF, 0xFFFE, 0xFFFF, 0xFFFE]) && !is_record(&[10, 0, 2, 0, 0xFFFF, 31]));
    }

    #[test]
    fn curves_misread_from_a_splines_points_are_left_out() {
        let mut sk = Sketch::default();
        let points = [(20, 0.0, 0.0, true), (21, 0.009, 0.009, true), (22, 0.002, 0.0, true), (23, 0.001, 0.001, true)];
        sk.points = points.iter().map(|x| (x.0, (x.1, x.2))).collect();
        sk.splines = vec![vec![20, 23, 22]];
        sk.lines = vec![(20, 22), (20, 21)];
        sk.circles = vec![(23, 0.001f64.hypot(0.001))];
        sk.construction = [1].into();
        sk.curve_of = [(("line".to_string(), 1), "l1".to_string()), (("line".to_string(), 2), "l2".to_string())].into_iter().collect();
        let ents = [Ent::S(1, 0, 2, 1, [3, 0x8002, 3, 0x8001, 0, 0xFFFF]), Ent::S(2, 0, 1, 1, [0; 6])];
        not_round(&mut sk, &ents, &points);
        assert_eq!((sk.lines.clone(), sk.circles.len(), sk.construction.contains(&0)), (vec![(20, 21)], 0, true));
        assert_eq!(sk.curve_of.values().cloned().collect::<Vec<_>>(), ["l1"]);
        // a line a record draws stays
        sk.lines = vec![(20, 22)];
        not_round(&mut sk, &[Ent::S(3, 0, 2, 1, [0; 6])], &points);
        assert_eq!(sk.lines.len(), 1);
    }

    #[test]
    fn closed_curve_gets_its_end_knots() {
        let poles = [(1.0, -1.0), (1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0), (1.0, 1.0)];
        let (degree, at, out) = clamped(2, &(0..9).map(f64::from).collect::<Vec<_>>(), &poles).unwrap();
        assert_eq!((&at[..3], &at[at.len() - 3..], at.len()), (&[0.0; 3][..], &[1.0; 3][..], out.len() + 3));
        assert!(dist(out[0], (1.0, 0.0)) < 1e-12 && dist(out[out.len() - 1], (1.0, 0.0)) < 1e-12);
        let mut sk = Sketch::default();
        sk.points.insert(1, out[0]);
        sk.splines = vec![vec![1, 1]];
        sk.spline_curves = vec![Some((degree, at, out))];
        assert!(dist(outline(&sk, 0)[4], (0.75, 0.75)) < 1e-12);
        assert_eq!(crate::design::loops(&sk).len(), 1);
        sk.construction_splines.insert(0);
        assert!(crate::design::loops(&sk).is_empty());
    }
}
