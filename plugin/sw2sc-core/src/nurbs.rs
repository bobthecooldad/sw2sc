//! Small NURBS toolkit: evaluation, trimming and interpolation (port of `sw2sc/nurbs.py`).
//! Textbook algorithms (Cox-de Boor evaluation, chord-length cubic interpolation solved as a
//! banded linear system). Knots are full (expanded) vectors here.

pub type P = Vec<f64>;

pub fn dist(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f64>().sqrt()
}

pub fn expand_knots(knots: &[f64], mults: &[i64]) -> Vec<f64> {
    let mut out = Vec::new();
    for (k, m) in knots.iter().zip(mults) {
        // (a damaged multiplicity must not fill memory; the size check refuses the result)
        for _ in 0..(*m).max(0).min((1 << 20) - out.len() as i64) {
            out.push(*k);
        }
    }
    out
}

/// Knots this close are one (a rounding error apart; see the Python).
pub fn knot_eps(full: &[f64]) -> f64 {
    1e-12 * full.iter().fold(1.0f64, |m, k| m.max(k.abs()))
}

pub fn compress_knots(full: &[f64], eps: f64) -> (Vec<f64>, Vec<i64>) {
    let (mut ks, mut ms): (Vec<f64>, Vec<i64>) = (vec![], vec![]);
    for &k in full {
        if ks.last().is_some_and(|l| (k - l).abs() <= eps) {
            *ms.last_mut().unwrap() += 1;
        } else {
            ks.push(k);
            ms.push(1);
        }
    }
    (ks, ms)
}

/// Span index for parameter u; n = number of control points - 1.
pub fn find_span(n: usize, p: usize, u: f64, uk: &[f64]) -> usize {
    if u >= uk[n + 1] {
        return n;
    }
    if u <= uk[p] {
        return p;
    }
    let k = uk.partition_point(|x| *x <= u) as isize - 1; // bisect_right - 1
    (k.max(p as isize) as usize).min(n)
}

pub fn basis(span: usize, u: f64, p: usize, uk: &[f64]) -> Vec<f64> {
    let mut n = vec![0.0; p + 1];
    n[0] = 1.0;
    let mut left = vec![0.0; p + 1];
    let mut right = vec![0.0; p + 1];
    for j in 1..=p {
        left[j] = u - uk[span + 1 - j];
        right[j] = uk[span + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            let den = right[r + 1] + left[j - r];
            let tmp = if den != 0.0 { n[r] / den } else { 0.0 };
            n[r] = saved + right[r + 1] * tmp;
            saved = left[j - r] * tmp;
        }
        n[j] = saved;
    }
    n
}

#[derive(Clone, Debug)]
pub struct Curve {
    pub p: usize,
    pub u: Vec<f64>,
    pub pts: Vec<P>,
    pub w: Option<Vec<f64>>,
}

#[derive(Debug)]
pub struct NurbsError(pub String);

impl Curve {
    pub fn new(degree: usize, knots: Vec<f64>, pts: Vec<P>, weights: Option<Vec<f64>>) -> Result<Self, NurbsError> {
        if pts.len() <= degree || knots.len() != pts.len() + degree + 1 {
            return Err(NurbsError(format!("bad B-spline: {} knots, {} points, degree {}", knots.len(), pts.len(), degree)));
        }
        Ok(Curve { p: degree, u: knots, pts, w: weights })
    }

    pub fn domain(&self) -> (f64, f64) {
        (self.u[self.p], self.u[self.pts.len()])
    }

    pub fn at(&self, u: f64) -> P {
        let n = self.pts.len() - 1;
        let s = find_span(n, self.p, u, &self.u);
        let nb = basis(s, u, self.p, &self.u);
        let dim = self.pts[0].len();
        let mut acc = vec![0.0; dim];
        let mut wsum = 0.0;
        for (j, b) in nb.iter().enumerate().take(self.p + 1) {
            let i = s - self.p + j;
            let w = self.w.as_ref().map_or(1.0, |w| w[i]);
            let c = b * w;
            wsum += c;
            for d in 0..dim {
                acc[d] += c * self.pts[i][d];
            }
        }
        if wsum != 0.0 { acc.iter().map(|a| a / wsum).collect() } else { acc }
    }

    /// Boehm knot insertion on homogeneous points.
    fn insert(&mut self, u: f64) {
        let p = self.p;
        let n = self.pts.len() - 1;
        let k = find_span(n, p, u, &self.u);
        let dim = self.pts[0].len();
        let h: Vec<Vec<f64>> = (0..self.pts.len())
            .map(|i| {
                let w = self.w.as_ref().map_or(1.0, |w| w[i]);
                let mut v: Vec<f64> = self.pts[i].iter().map(|c| c * w).collect();
                if let Some(ws) = &self.w {
                    v.push(ws[i]);
                }
                v
            })
            .collect();
        let mut q: Vec<Vec<f64>> = Vec::new();
        for i in 0..=h.len() {
            if i + p <= k {
                q.push(h[i].clone());
            } else if i > k {
                q.push(h[i - 1].clone());
            } else {
                let den = self.u[i + p] - self.u[i];
                let a = if den != 0.0 { (u - self.u[i]) / den } else { 0.0 };
                q.push(h[i].iter().zip(&h[i - 1]).map(|(x, y)| a * x + (1.0 - a) * y).collect());
            }
        }
        let mut nu = self.u[..=k].to_vec();
        nu.push(u);
        nu.extend_from_slice(&self.u[k + 1..]);
        self.u = nu;
        if self.w.is_some() {
            self.w = Some(q.iter().map(|hh| hh[dim]).collect());
            self.pts = q.iter().map(|hh| {
                let w = if hh[dim] != 0.0 { hh[dim] } else { 1.0 };
                hh[..dim].iter().map(|c| c / w).collect()
            }).collect();
        } else {
            self.pts = q;
        }
    }

    /// The piece of the curve between parameters a < b, as a clamped curve.
    pub fn sub(&self, a: f64, b: f64) -> Result<Curve, NurbsError> {
        let mut c = self.clone();
        let (lo, hi) = c.domain();
        let eps = 1e-12 * 1f64.max((hi - lo).abs());
        let snap = |u: f64, ks: &[f64]| -> f64 {
            let u = u.max(lo).min(hi);
            ks.iter().copied().find(|k| (k - u).abs() <= eps).unwrap_or(u)
        };
        let (a, b) = (snap(a, &c.u), snap(b, &c.u));
        if b - a <= eps {
            return Err(NurbsError("empty curve piece".into()));
        }
        for u in [a, b] {
            let have = c.u.iter().filter(|k| **k == u).count();
            for _ in 0..c.p.saturating_sub(have) {
                c.insert(u);
            }
        }
        let ia = c.u.iter().position(|k| *k == a).ok_or(NurbsError("knot".into()))?;
        let ma = c.u.iter().filter(|k| **k == a).count();
        let jb = c.u.len() - 1 - c.u.iter().rev().position(|k| *k == b).ok_or(NurbsError("knot".into()))?;
        let mb = c.u.iter().filter(|k| **k == b).count();
        let mut kk = vec![a; (c.p + 1).saturating_sub(ma)];
        kk.extend_from_slice(&c.u[ia..=jb]);
        kk.extend(vec![b; (c.p + 1).saturating_sub(mb)]);
        let p0 = (ia + ma) as isize - c.p as isize - 1;
        let npts = kk.len() - c.p - 1;
        if p0 < 0 || p0 as usize + npts > c.pts.len() {
            return Err(NurbsError("piece out of range".into()));
        }
        let p0 = p0 as usize;
        Curve::new(c.p, kk, c.pts[p0..p0 + npts].to_vec(), c.w.as_ref().map(|w| w[p0..p0 + npts].to_vec()))
    }

    /// (parameter, distance) of the curve point nearest q.
    pub fn closest(&self, q: &[f64], samples: usize) -> (f64, f64) {
        let (lo, hi) = self.domain();
        let n = if samples > 0 { samples } else { 64.max(4 * self.pts.len()) };
        let mut best = (lo, f64::INFINITY);
        for i in 0..=n {
            let u = lo + (hi - lo) * i as f64 / n as f64;
            let d = dist(&self.at(u), q);
            if d < best.1 {
                best = (u, d);
            }
        }
        let (mut u, mut d) = best;
        let mut h = (hi - lo) / n as f64;
        for _ in 0..60 {
            let mut moved = false;
            for uu in [u - h, u + h] {
                let uu = uu.max(lo).min(hi);
                let dd = dist(&self.at(uu), q);
                if dd < d {
                    u = uu;
                    d = dd;
                    moved = true;
                }
            }
            if !moved {
                h /= 2.0;
                if h < 1e-15 * 1f64.max((hi - lo).abs()) {
                    break;
                }
            }
        }
        (u, d)
    }
}

#[derive(Clone, Debug)]
pub struct Surface {
    pub pu: usize,
    pub pv: usize,
    pub u: Vec<f64>,
    pub v: Vec<f64>,
    pub g: Vec<Vec<[f64; 3]>>,
    pub w: Option<Vec<Vec<f64>>>,
    /// Periodic in u, in v: a parameter outside the domain is taken a period further in.
    pub periodic: [bool; 2],
}

impl Surface {
    pub fn new(pu: usize, pv: usize, u: Vec<f64>, v: Vec<f64>, g: Vec<Vec<[f64; 3]>>, w: Option<Vec<Vec<f64>>>) -> Result<Self, NurbsError> {
        if g.len() <= pu || g[0].len() <= pv || u.len() != g.len() + pu + 1 || v.len() != g[0].len() + pv + 1 {
            return Err(NurbsError("bad B-spline surface dimensions".into()));
        }
        Ok(Surface { pu, pv, u, v, g, w, periodic: [false; 2] })
    }

    pub fn domain(&self) -> ((f64, f64), (f64, f64)) {
        ((self.u[self.pu], self.u[self.g.len()]), (self.v[self.pv], self.v[self.g[0].len()]))
    }

    /// The same surface over the same domain with clamped knot vectors (end knots repeated
    /// degree + 1 times), as a periodic surface's are not: knots are inserted at the domain's
    /// ends and the control points outside it dropped.
    pub fn clamped(&self) -> Result<Surface, NurbsError> {
        let clamped = |k: &[f64], p: usize| k[..=p].iter().all(|x| *x == k[0]) && k[k.len() - 1 - p..].iter().all(|x| *x == k[k.len() - 1]);
        let mut s = self.clone();
        if !clamped(&s.u, s.pu) {
            // each column (fixed v) as a curve along u
            let (a, b) = s.domain().0;
            let nv = s.g[0].len();
            let mut cols = Vec::with_capacity(nv);
            for j in 0..nv {
                let pts: Vec<P> = s.g.iter().map(|r| r[j].to_vec()).collect();
                let w = s.w.as_ref().map(|w| w.iter().map(|r| r[j]).collect());
                cols.push(Curve::new(s.pu, s.u.clone(), pts, w)?.sub(a, b)?);
            }
            let n = cols[0].pts.len();
            s.g = (0..n).map(|i| cols.iter().map(|c| [c.pts[i][0], c.pts[i][1], c.pts[i][2]]).collect()).collect();
            s.w = s.w.as_ref().map(|_| (0..n).map(|i| cols.iter().map(|c| c.w.as_ref().map_or(1.0, |w| w[i])).collect()).collect());
            s.u = cols[0].u.clone();
        }
        if !clamped(&s.v, s.pv) {
            // each row (fixed u) as a curve along v
            let (a, b) = s.domain().1;
            let mut rows = Vec::with_capacity(s.g.len());
            for (i, r) in s.g.iter().enumerate() {
                let pts: Vec<P> = r.iter().map(|q| q.to_vec()).collect();
                let w = s.w.as_ref().map(|w| w[i].clone());
                rows.push(Curve::new(s.pv, s.v.clone(), pts, w)?.sub(a, b)?);
            }
            s.g = rows.iter().map(|c| c.pts.iter().map(|q| [q[0], q[1], q[2]]).collect()).collect();
            s.w = s.w.as_ref().map(|_| rows.iter().map(|c| c.w.clone().unwrap_or_else(|| vec![1.0; c.pts.len()])).collect());
            s.v = rows[0].u.clone();
        }
        Ok(s)
    }

    pub fn at(&self, u: f64, v: f64) -> [f64; 3] {
        let ((u0, u1), (v0, v1)) = self.domain();
        let wrap = |t: f64, a: f64, b: f64, on: bool| if on && b > a { a + (t - a).rem_euclid(b - a) } else { t };
        let (u, v) = (wrap(u, u0, u1, self.periodic[0]), wrap(v, v0, v1, self.periodic[1]));
        let (nu, nv) = (self.g.len() - 1, self.g[0].len() - 1);
        let su = find_span(nu, self.pu, u, &self.u);
        let sv = find_span(nv, self.pv, v, &self.v);
        let bu = basis(su, u, self.pu, &self.u);
        let bv = basis(sv, v, self.pv, &self.v);
        let mut acc = [0.0; 3];
        let mut wsum = 0.0;
        for (a, nua) in bu.iter().enumerate() {
            let i = su - self.pu + a;
            for (b, nvb) in bv.iter().enumerate() {
                let j = sv - self.pv + b;
                let w = self.w.as_ref().map_or(1.0, |w| w[i][j]);
                let c = nua * nvb * w;
                wsum += c;
                let q = self.g[i][j];
                acc[0] += c * q[0];
                acc[1] += c * q[1];
                acc[2] += c * q[2];
            }
        }
        if wsum != 0.0 { [acc[0] / wsum, acc[1] / wsum, acc[2] / wsum] } else { acc }
    }
}

/// The blossom of the polynomial segment with control points `poles` on [a, b], at the
/// arguments `ts` (de Casteljau with one parameter per level).
pub fn blossom(poles: &[[f64; 3]], a: f64, b: f64, ts: &[f64]) -> [f64; 3] {
    let n = poles.len() - 1;
    let mut cur: Vec<[f64; 3]> = poles.to_vec();
    for k in 0..n {
        let lam = (ts[k] - a) / (b - a);
        cur = (0..cur.len() - 1)
            .map(|i| {
                let (x, y) = (cur[i], cur[i + 1]);
                [x[0] + lam * (y[0] - x[0]), x[1] + lam * (y[1] - x[1]), x[2] + lam * (y[2] - x[2])]
            })
            .collect();
    }
    cur[0]
}

/// One pole line's two ends re-blossomed for the shifted clamped knots (in place; the knots move
/// once per end). See the Python `grow_end`.
fn grow_end(lines: &mut [&mut [[f64; 3]]], knots: &mut [f64], deg: usize, start: bool, want: f64) {
    let d3 = |a: [f64; 3], b: [f64; 3]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    if start {
        let span = (knots[deg], knots[deg + 1]);
        let phys = lines.iter().map(|l| d3(l[0], l[deg])).fold(0.0f64, f64::max);
        let d = (want / phys.max(1e-9)).min(0.5) * (span.1 - span.0);
        for line in lines.iter_mut() {
            let poles: Vec<[f64; 3]> = line[..deg + 1].to_vec();
            for i in 0..=deg {
                let mut ts = vec![span.0 - d; deg - i];
                ts.extend(vec![span.1; i]);
                line[i] = blossom(&poles, span.0, span.1, &ts);
            }
        }
        for k in knots.iter_mut().take(deg + 1) {
            *k = span.0 - d;
        }
    } else {
        let n = knots.len();
        let span = (knots[n - deg - 2], knots[n - deg - 1]);
        let phys = lines.iter().map(|l| d3(l[l.len() - 1], l[l.len() - 1 - deg])).fold(0.0f64, f64::max);
        let d = (want / phys.max(1e-9)).min(0.5) * (span.1 - span.0);
        for line in lines.iter_mut() {
            let base = line.len() - deg - 1;
            let poles: Vec<[f64; 3]> = line[base..].to_vec();
            for i in 0..=deg {
                let mut ts = vec![span.0; deg - i];
                ts.extend(vec![span.1 + d; i]);
                line[base + i] = blossom(&poles, span.0, span.1, &ts);
            }
        }
        for k in (n - 1 - deg..n).rev() {
            knots[k] = span.1 + d;
        }
    }
}

/// The surface with its parameter box grown by about `mm` on all four sides, the surface itself
/// unchanged where it was: every v span is first made a standalone Bezier (interior knots raised
/// to full multiplicity), then the end spans' clamped knots shift outward and their poles are
/// re-blossomed, continuing the end polynomials past the boundary (a surface cut's imprint ends
/// exactly on the body's faces, and a split's tool must reach past them). Non-rational only.
pub fn extend_bsurface(s: &Surface, mm: f64) -> Surface {
    let mut g: Vec<Vec<[f64; 3]>> = s.g.clone(); // g[u-index][v-index]
    let mut u: Vec<f64> = s.u.clone();
    let mut v: Vec<f64> = s.v.clone();
    let (pu, pv) = (s.pu, s.pv);
    let want = mm / 1000.0; // the geometry is in metres

    // v first: every interior knot to full multiplicity, so each span is its own Bezier
    let mut interior: Vec<f64> = v[pv + 1..v.len() - pv - 1].to_vec();
    interior.sort_by(|a, b| a.partial_cmp(b).unwrap());
    interior.dedup();
    for uu in interior {
        while v.iter().filter(|x| **x == uu).count() < pv {
            let n = g[0].len() - 1;
            let k = (pv..=n)
                .filter(|&i| (v[i] <= uu && uu < v[i + 1]) || (i == n && v[i] == uu))
                .max()
                .unwrap();
            let alphas: Vec<(usize, f64)> =
                (k + 1 - pv..=k).map(|i| (i, (uu - v[i]) / (v[i + pv] - v[i]))).collect();
            for line in g.iter_mut() {
                let mut out: Vec<[f64; 3]> = line[..k + 1 - pv].to_vec();
                for &(i, a) in &alphas {
                    let (x, y) = (line[i], line[i - 1]);
                    out.push([a * x[0] + (1.0 - a) * y[0], a * x[1] + (1.0 - a) * y[1], a * x[2] + (1.0 - a) * y[2]]);
                }
                out.extend_from_slice(&line[k..]);
                *line = out;
            }
            v = [&v[..k + 1], &[uu], &v[k + 1..]].concat();
        }
    }

    let mut rows: Vec<&mut [[f64; 3]]> = g.iter_mut().map(|r| r.as_mut_slice()).collect();
    grow_end(&mut rows, &mut v, pv, true, want);
    grow_end(&mut rows, &mut v, pv, false, want);
    drop(rows);
    // u: each v-column is a u-line
    let nv = g[0].len();
    let mut cols: Vec<Vec<[f64; 3]>> = (0..nv).map(|c| (0..g.len()).map(|i| g[i][c]).collect()).collect();
    {
        let mut col_refs: Vec<&mut [[f64; 3]]> = cols.iter_mut().map(|c| c.as_mut_slice()).collect();
        grow_end(&mut col_refs, &mut u, pu, true, want);
        grow_end(&mut col_refs, &mut u, pu, false, want);
    }
    for (c, col) in cols.into_iter().enumerate() {
        for (i, p) in col.into_iter().enumerate() {
            g[i][c] = p;
        }
    }
    Surface::new(pu, pv, u, v, g, None).unwrap_or_else(|_| s.clone())
}

/// Gaussian elimination with partial pivoting (systems here are small and banded).
fn solve(a: &[Vec<f64>], b: &[Vec<f64>]) -> Result<Vec<Vec<f64>>, NurbsError> {
    let n = a.len();
    let k = b[0].len();
    let mut m: Vec<Vec<f64>> = a.iter().zip(b).map(|(r, bb)| r.iter().chain(bb.iter()).copied().collect()).collect();
    for c in 0..n {
        let mut piv = c;
        for r in c..n {
            if m[r][c].abs() > m[piv][c].abs() {
                piv = r;
            }
        }
        if m[piv][c].abs() < 1e-300 {
            return Err(NurbsError("singular interpolation system".into()));
        }
        m.swap(c, piv);
        let inv = 1.0 / m[c][c];
        for r in (c + 1)..n.min(c + 8) {
            let f = m[r][c] * inv;
            if f != 0.0 {
                let mc = m[c].clone();
                for j in c..n + k {
                    m[r][j] -= f * mc[j];
                }
            }
        }
    }
    let mut x = vec![vec![0.0; k]; n];
    for r in (0..n).rev() {
        for j in 0..k {
            let s = m[r][n + j] - ((r + 1)..n.min(r + 8)).map(|c| m[r][c] * x[c][j]).sum::<f64>();
            x[r][j] = s / m[r][r];
        }
    }
    Ok(x)
}

pub fn chord_params(pts: &[P]) -> Vec<f64> {
    let mut d = vec![0.0];
    for w in pts.windows(2) {
        d.push(d.last().unwrap() + dist(&w[0], &w[1]));
    }
    let total = if *d.last().unwrap() != 0.0 { *d.last().unwrap() } else { 1.0 };
    d.iter().map(|x| x / total).collect()
}

/// Curve through all points (clamped, averaged knots).
pub fn interpolate(pts: &[P], degree: usize, params: Option<&[f64]>, dedupe: bool) -> Result<Curve, NurbsError> {
    interpolate_with(pts, degree, params, dedupe, false)
}

/// As interpolate; at_points: a cubic's knots are at its points, so that it can be cut at one
/// without leaving a sliver of a span beside the cut.
fn interpolate_with(pts: &[P], degree: usize, params: Option<&[f64]>, dedupe: bool, at_points: bool) -> Result<Curve, NurbsError> {
    let mut q: Vec<P> = vec![pts[0].clone()];
    for x in &pts[1..] {
        if !dedupe || dist(x, q.last().unwrap()) > 1e-12 {
            q.push(x.clone());
        }
    }
    if q.len() < 2 {
        q = vec![pts[0].clone(), pts[pts.len() - 1].clone()];
    }
    let n = q.len();
    let p = degree.min(n - 1);
    let t: Vec<f64> = match params {
        Some(ps) if ps.len() == n => ps.to_vec(),
        _ => chord_params(&q),
    };
    let mut uk = vec![0.0; p + 1];
    for j in 1..(n - p) {
        uk.push(if at_points && p == 3 { t[j + 1] } else { t[j..j + p].iter().sum::<f64>() / p as f64 });
    }
    uk.extend(vec![1.0; p + 1]);
    if p == 1 {
        return Curve::new(1, uk, q, None);
    }
    let mut a = Vec::with_capacity(n);
    for &ti in t.iter().take(n) {
        let s = find_span(n - 1, p, ti, &uk);
        let mut row = vec![0.0; n];
        for (j, b) in basis(s, ti, p, &uk).iter().enumerate() {
            row[s - p + j] = *b;
        }
        a.push(row);
    }
    let x = solve(&a, &q)?;
    Curve::new(p, uk, x, None)
}

/// Points a ring is carried on past its seam at each end before it is fitted.
const RING_LAP: usize = 12;

/// A closed run (the last item is the first) carried on past its seam at both ends, and how far.
fn lapped<T: Clone>(q: &[T]) -> (Vec<T>, usize) {
    let lap = RING_LAP.min(q.len() - 1);
    let n = q.len();
    ([&q[n - 1 - lap..n - 1], q, &q[1..1 + lap]].concat(), lap)
}

/// Curve through a smooth closed run of points (the last one is the first). It is fitted some
/// points past the seam at both ends and cut back there, so that it runs through the seam as it
/// does anywhere else; a curve that ends at the seam is a guess in the spans beside it.
pub fn interpolate_ring(pts: &[P], degree: usize) -> Result<Curve, NurbsError> {
    let (q, lap) = lapped(pts);
    let t = chord_params(&q);
    let mut c = interpolate_with(&q, degree, Some(&t), false, true)?.sub(t[lap], t[t.len() - 1 - lap])?;
    *c.pts.last_mut().unwrap() = c.pts[0].clone();
    Ok(c)
}

/// Surface through a rows x cols grid of points (rows -> u, cols -> v). ring: the last row is
/// the first one again, and the surface runs smoothly through it (see interpolate_ring).
pub fn interpolate_grid(grid: &[Vec<[f64; 3]>], degree: usize, ring: bool) -> Result<Surface, NurbsError> {
    let (over, lap) = if ring { lapped(grid) } else { (vec![], 0) };
    let grid = if ring { &over[..] } else { grid };
    let (rows, cols) = (grid.len(), grid[0].len());
    let colp: Vec<Vec<f64>> = (0..cols).map(|j| chord_params(&(0..rows).map(|i| grid[i][j].to_vec()).collect::<Vec<_>>())).collect();
    let mut tu: Vec<f64> = (0..rows).map(|i| colp.iter().map(|c| c[i]).sum::<f64>() / cols as f64).collect();
    let rowp: Vec<Vec<f64>> = (0..rows).map(|i| chord_params(&grid[i].iter().map(|x| x.to_vec()).collect::<Vec<_>>())).collect();
    let mut tv: Vec<f64> = (0..cols).map(|j| rowp.iter().map(|r| r[j]).sum::<f64>() / rows as f64).collect();
    // make strictly increasing (as the Python, t[0] moved to 0 first and the rest from it)
    for t in [&mut tu, &mut tv] {
        for i in 1..t.len() {
            if t[i] <= t[i - 1] {
                t[i] = t[i - 1] + 1e-9;
            }
        }
        let span = if t[t.len() - 1] - t[0] != 0.0 { t[t.len() - 1] - t[0] } else { 1.0 };
        for i in 0..t.len() {
            t[i] = (t[i] - t[0]) / span;
        }
    }
    let rows_c: Vec<Curve> = (0..rows)
        .map(|i| interpolate(&grid[i].iter().map(|x| x.to_vec()).collect::<Vec<_>>(), degree, Some(&tv), false))
        .collect::<Result<_, _>>()?;
    let vk = rows_c[0].u.clone();
    let ncols = vk.len() - rows_c[0].p - 1;
    let mut cols_c: Vec<Curve> = (0..ncols)
        .map(|j| interpolate_with(&(0..rows).map(|i| rows_c[i].pts[j].clone()).collect::<Vec<_>>(), degree, Some(&tu), false, ring))
        .collect::<Result<_, _>>()?;
    if ring {
        for c in &mut cols_c {
            *c = c.sub(tu[lap], tu[tu.len() - 1 - lap])?;
            *c.pts.last_mut().unwrap() = c.pts[0].clone();
        }
    }
    let uk = cols_c[0].u.clone();
    let g: Vec<Vec<[f64; 3]>> = (0..cols_c[0].pts.len()).map(|i| cols_c.iter().map(|c| [c.pts[i][0], c.pts[i][1], c.pts[i][2]]).collect()).collect();
    Surface::new(cols_c[0].p, rows_c[0].p, uk, vk, g, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamping_keeps_a_periodic_surface() {
        // unclamped (uniform) cubic in u, quadratic rational in v
        let (nu, nv) = (7, 5);
        let g: Vec<Vec<[f64; 3]>> = (0..nu).map(|i| (0..nv).map(|j| [i as f64, (j * j) as f64 * 0.3, ((i + j) % 3) as f64]).collect()).collect();
        let w: Vec<Vec<f64>> = (0..nu).map(|i| (0..nv).map(|j| 1.0 + 0.1 * ((i + 2 * j) % 4) as f64).collect()).collect();
        let u: Vec<f64> = (0..nu + 4).map(|k| k as f64 - 3.0).collect();
        let v: Vec<f64> = (0..nv + 3).map(|k| 0.5 * k as f64).collect();
        let s = Surface::new(3, 2, u, v, g, Some(w)).unwrap();
        let c = s.clamped().unwrap();
        assert_eq!(s.domain(), c.domain());
        assert!(c.u[..4].iter().all(|k| *k == c.u[0]) && c.v[c.v.len() - 3..].iter().all(|k| *k == c.v[c.v.len() - 1]));
        let ((u0, u1), (v0, v1)) = s.domain();
        for i in 0..=10 {
            for j in 0..=10 {
                let (uu, vv) = (u0 + (u1 - u0) * i as f64 / 10.0, v0 + (v1 - v0) * j as f64 / 10.0);
                assert!(dist(&s.at(uu, vv), &c.at(uu, vv)) < 1e-9, "at {uu} {vv}");
            }
        }
    }

    fn wavy(t: f64) -> [f64; 3] {
        // a smooth closed curve whose curvature varies, also at t = 0
        let r = 10.0 + 2.0 * (3.0 * t + 0.4).sin();
        [r * t.cos(), r * t.sin(), (2.0 * t + 1.0).sin()]
    }

    fn off_wavy(p: &[f64], mut t: f64) -> f64 {
        let mut step = 0.02;
        for _ in 0..60 {
            t = [t - step, t, t + step].into_iter().min_by(|a, b| dist(&wavy(*a), p).total_cmp(&dist(&wavy(*b), p))).unwrap();
            step *= 0.7;
        }
        dist(&wavy(t), p)
    }

    #[test]
    fn a_closed_curve_is_as_good_at_its_seam_as_elsewhere() {
        let tau = 2.0 * std::f64::consts::PI;
        // the largest gap in the two spans either side of t = 0, the seam at point `first`
        let worst = |first: usize| {
            let pts: Vec<P> = (0..=48).map(|i| wavy(tau * (first + i % 48) as f64 / 48.0).to_vec()).collect();
            let c = interpolate_ring(&pts, 3).unwrap();
            let (lo, hi) = c.domain();
            assert_eq!(c.at(lo), c.at(hi));
            (0..=960)
                .map(|i| i as f64 / 960.0)
                .map(|s| (first as f64 / 48.0 + s, c.at(lo + (hi - lo) * s)))
                .filter(|(t, _)| t.rem_euclid(1.0).min((-t).rem_euclid(1.0)) < 2.0 / 48.0)
                .map(|(t, p)| off_wavy(&p, tau * t))
                .fold(0.0, f64::max)
        };
        let (seam, inner) = (worst(0), worst(24));
        assert!(seam < 1.2 * inner, "off by {seam} beside the seam, by {inner} there with the seam elsewhere");
    }

    #[test]
    fn cutting_a_ring_leaves_no_sliver_of_a_span() {
        // points a hair from even put averaged knots a hair from them
        let at = |i: usize| 2.0 * std::f64::consts::PI * i as f64 / 128.0 + 1e-8 * (5.0 * i as f64).sin();
        let pts: Vec<P> = (0..=128).map(|i| at(i % 128)).map(|t| vec![t.cos(), t.sin(), 0.0]).collect();
        let c = interpolate_ring(&pts, 3).unwrap();
        let legs: Vec<f64> = c.pts.windows(2).map(|w| dist(&w[0], &w[1])).collect();
        let (lo, hi) = legs.iter().fold((f64::INFINITY, 0.0f64), |(a, b), l| (a.min(*l), b.max(*l)));
        assert!(lo > 0.1 * hi, "legs of {lo} to {hi}");
    }

    #[test]
    fn a_ring_surface_is_smooth_through_its_seam() {
        let tau = 2.0 * std::f64::consts::PI;
        let grid: Vec<Vec<[f64; 3]>> = (0..=48).map(|i| wavy(tau * (i % 48) as f64 / 48.0)).map(|p| (0..6).map(|j| [p[0], p[1], p[2] + 0.1 * j as f64]).collect()).collect();
        let s = interpolate_grid(&grid, 3, true).unwrap();
        let ((u0, u1), (v0, v1)) = s.domain();
        let h = 1e-6 * (u1 - u0);
        for v in [v0, (v0 + v1) / 2.0, v1] {
            let (a, b, c) = (s.at(u1 - h, v), s.at(u0, v), s.at(u0 + h, v));
            assert!(dist(&s.at(u1, v), &b) < 1e-12);
            let (l, r): (Vec<f64>, Vec<f64>) = ((0..3).map(|k| (b[k] - a[k]) / h).collect(), (0..3).map(|k| (c[k] - b[k]) / h).collect());
            assert!(dist(&l, &r) < 1e-3 * dist(&l, &[0.0; 3]), "{l:?} {r:?}");
        }
    }
}
