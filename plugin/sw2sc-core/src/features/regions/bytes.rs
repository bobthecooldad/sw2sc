use super::*;

/// The offset after class `name` at p: declared there, or given by a number.
pub(super) fn after(b: &[u8], p: usize, name: &[u8]) -> Option<usize> {
    let head = b.get(p..p + 6);
    if head.is_some_and(|h| h[..2] == [0xff, 0xff] && h[2] <= 0x40 && h[3] == 0 && h[4] as usize == name.len() && h[5] == 0)
        && b.get(p + 6..p + 6 + name.len()) == Some(name) {
        return Some(p + 6 + name.len());
    }
    (*b.get(p + 1)? >= 0x80).then_some(p + 2)
}

pub(super) fn zeros(b: &[u8], lo: usize, hi: usize) -> bool {
    b.get(lo..hi).is_some_and(|x| x.iter().all(|c| *c == 0))
}

/// The offset after an edge's class, where an edge reference starts at p.
pub(super) fn edge_start(b: &[u8], p: usize) -> Option<usize> {
    let q = after(b, p, EDGE)?;
    let kind = matches!(b.get(q), Some(1..=3)) && matches!(b.get(q + 4), Some(0 | 1))
        || b.get(q) == Some(&4) && matches!(b.get(q + 4), Some(0..=3));
    (kind && zeros(b, q + 1, q + 4) && zeros(b, q + 5, q + 8)
        && matches!(b.get(q + 8), Some(4 | 5)) && zeros(b, q + 9, q + 12)).then_some(q)
}

pub(super) fn edge_at(b: &[u8], p: usize) -> Option<usize> {
    let q = edge_start(b, p)?;
    (*b.get(q + 13)? <= 7 && zeros(b, q + 14, q + 20) && q + 36 <= b.len()).then_some(q + 36)
}

pub(super) fn contour_at(b: &[u8], p: usize) -> Option<usize> {
    let q = after(b, p, CONTOUR)?;
    (*b.get(q + 1)? <= 7 && edge_start(b, q + 2).is_some()).then_some(q)
}

/// (how many regions, the offset of the first) of a choice at p that picks any.
pub(super) fn chooser_at(b: &[u8], p: usize) -> Option<(usize, usize)> {
    let q = after(b, p, CHOOSER)?;
    (*b.get(q)? > 0 && *b.get(q + 1)? == 0 && contour_at(b, q + 2).is_some()).then(|| (b[q] as usize, q + 2))
}

/// The offset after the vertex an edge can carry, which ends `02 00*11`, a reference following.
pub(super) fn vertex_end(b: &[u8], p: usize) -> Option<usize> {
    let q = p + 12;
    let named = |q: usize| b.get(q..q + 9).is_some_and(|x| x[..2] == [0xff, 0xff] && x[2] <= 0x40 && x[3] == 0
        && (4..=0x40).contains(&x[4]) && x[5] == 0 && x[6..8] == *b"mo");
    if b.get(p) != Some(&2) {
        return None;
    }
    (zeros(b, p + 1, q) && ((b.get(q + 1).is_some_and(|c| *c >= 0x80) && zeros(b, q + 2, q + 4)) || named(q))).then_some(q)
}

/// The same for a vertex on a full circle, which ends `02 00*7`, a reference's two classes following.
pub(super) fn round_vertex_end(b: &[u8], p: usize) -> Option<usize> {
    let q = p + 8;
    (b.get(p) == Some(&2) && zeros(b, p + 1, q) && b.get(q + 1).is_some_and(|c| *c >= 0x80) && zeros(b, q + 2, q + 4)
        && b.get(q + 5).is_some_and(|c| *c >= 0x80)).then_some(q)
}

/// `at` at p, or where `within` allows it at the first offset after p that it matches.
pub(super) fn search(b: &[u8], p: usize, within: usize, at: fn(&[u8], usize) -> Option<usize>) -> Option<usize> {
    if within == 0 {
        return at(b, p);
    }
    let end = (p + within).min(b.len());
    (p..end).find_map(|k| at(&b[..end], k))
}

pub(super) fn class_at(b: &[u8], p: usize) -> Option<(Class, usize)> {
    if p + 6 > b.len() {
        return None;
    }
    let v = u16_at(b, p);
    if v == 0xFFFF {
        let end = p + 6 + b[p + 4] as usize;
        let name = b.get(p + 6..end)?;
        let good = b[p + 3] == 0 && b[p + 5] == 0 && name.len() > 1 && !name[0].is_ascii_digit()
            && name.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_');
        return good.then(|| (Class::Name(String::from_utf8_lossy(name).into_owned()), end));
    }
    (v >= 0x8000).then_some((Class::Number(v), p + 2))
}

/// One reference: (its class, (sketch id, stamp), segment number, the next offset).
pub(super) fn reference(b: &[u8], p: usize, sketches: &BTreeSet<u32>, known: Option<(u32, u32)>) -> Option<(Class, (u32, u32), Option<u32>, usize)> {
    let (class, q) = class_at(b, p)?;
    if b.get(q..q + 2) != Some(&[0, 0]) {
        return None;
    }
    let (_, r) = class_at(b, q + 2)?;
    for a in std::iter::once(r + 2).chain(r + 4..r + WRITTEN_OUT) {
        if a + 16 > b.len() {
            return None;
        }
        let at = (u32_at(b, a), u32_at(b, a + 4));
        if !known.map_or(sketches.contains(&at.0) && at.1 >= 0x1000_0000, |k| k == at) {
            continue;
        }
        let (number, zero) = (u32_at(b, a + 8), u32_at(b, a + 12));
        if number != 0 && zero == 0 {
            return Some((class, at, Some(number), a + 16));
        }
        if number == 0 {
            // a face, or no neighbour: the number is 0, and newer files add a u16
            return Some((class, at, None, if b[a + 12..a + 14] == [0, 0] { a + 14 } else { a + 12 }));
        }
    }
    None
}

/// The region whose edge count is at p.
pub(super) fn contour(b: &[u8], p: usize, sketches: &BTreeSet<u32>, mut known: Option<(u32, u32)>) -> Option<(Vec<Edge>, (u32, u32), usize)> {
    let count = u16_at(b, p) as usize;
    let mut p = p + 2;
    let mut edges: Vec<Written> = Vec::new();
    let mut indexed = Vec::new();
    for n in 0..count {
        let at = search(b, p, if n == 0 { 0 } else { 100 }, |b, p| edge_at(b, p).map(|_| p))?;
        let header = after(b, at, EDGE)?;
        let (kind, index) = (b[header], b[header + 4] as usize);
        p = edge_at(b, at)?;
        p = if kind == 4 {
            indexed_vertex(b, p, sketches, known)?
        } else if zeros(b, p, p + 2) {
            p + 2
        } else {
            search(b, p, 2 * WRITTEN_OUT, vertex_end).or_else(|| model_edge(b, p, sketches, known))
                .or_else(|| search(b, p, 2 * WRITTEN_OUT, round_vertex_end))?
        };
        let mut refs = Vec::new();
        for _ in 0..4 {
            let got = reference(b, p, sketches, known)?;
            known = Some(got.1);
            p = got.3;
            refs.push((got.0, got.2));
        }
        if kind == 4 {
            if count != 4 || index != n || refs[0].1.is_some() || refs[1].1.is_none()
                || refs[1].1 != refs[2].1 || refs[2].1 != refs[3].1 { return None; }
            indexed.push(refs[3].1);
        }
        let own = refs.pop()?;
        edges.push((refs[1].1, refs[2].1, own.1, own.0));
    }
    if !indexed.is_empty() && (indexed.len() != 4 || indexed.iter().any(|x| *x != indexed[0])) { return None; }
    Some((joined(edges)?, known?, p))
}

/// References after a circle vertex written as one of four indexed edges.
pub(super) fn indexed_vertex(b: &[u8], p: usize, sketches: &BTreeSet<u32>, known: Option<(u32, u32)>) -> Option<usize> {
    (p..(p + 2 * WRITTEN_OUT).min(b.len())).find(|&start| {
        let Some((_, key, None, mut at)) = reference(b, start, sketches, known) else { return false };
        let mut numbers = Vec::new();
        for _ in 0..3 {
            let Some((_, _, number, next)) = reference(b, at, sketches, Some(key)) else { return false };
            numbers.push(number);
            at = next;
        }
        numbers[0].is_some() && numbers.iter().all(|x| *x == numbers[0])
    })
}

/// Where the references of a model edge start, after a vertex that does not end as the others do:
/// the first place four references to faces read. None where there is none.
pub(super) fn model_edge(b: &[u8], p: usize, sketches: &BTreeSet<u32>, known: Option<(u32, u32)>) -> Option<usize> {
    (p..p + 2 * WRITTEN_OUT).find(|&start| {
        let (mut at, mut seen) = (start, known);
        (0..4).all(|_| match reference(b, at, sketches, seen) {
            Some((_, key, None, next)) => {
                (at, seen) = (next, Some(key));
                true
            }
            _ => false,
        })
    })
}

/// The edges without those that are no curve of the sketch (edges of the model, with no number),
/// where one lies between two pieces of one curve: the pieces are that curve again. None where one
/// lies anywhere else.
pub(super) fn joined(edges: Vec<Written>) -> Option<Vec<Edge>> {
    let unnumbered = edges.iter().any(|e| e.2.is_none());
    let (mut out, mut lead, mut gap): (Vec<Edge>, bool, bool) = (Vec::new(), false, false);
    for (before, after, own, class) in edges {
        let Some(own) = own else {
            (lead, gap) = (lead || out.is_empty(), !out.is_empty());
            continue;
        };
        match out.last_mut() {
            Some(last) if unnumbered && last.2 == own && (gap || last.1.is_none() || before.is_none()) => {
                (last.1, gap) = (after, false);
            }
            _ if gap => return None,
            _ => out.push((before, after, own, class)),
        }
    }
    if (lead || gap) && out.len() > 1 {
        // (it lies between the last piece and the first)
        if out[0].2 != out[out.len() - 1].2 {
            return None;
        }
        out[0].0 = out.pop()?.0;
    }
    Some(out)
}

/// The last region choice in b[start..end], the one the extrude recorded at `end` reads: (sketch
/// id, the edges of each region), None where there is none, or why it could not be read.
pub(super) fn region_bound(b: &[u8], p: usize) -> Option<(Class, [f64; 4])> {
    // (the `01 00` before the class follows 4, 8 or 12 bytes of the region's own data)
    (p + 4..=p + 12).step_by(4).find_map(|at| {
        if b.get(at..at + 2)? != [1, 0] { return None; }
        let (class, q) = class_at(b, at + 2)?;
        if b.get(q..q + 4)? != [1, 0, 0, 0] { return None; }
        let mut values = [0.0; 4];
        for (i, v) in values.iter_mut().enumerate() {
            *v = f64::from_le_bytes(b.get(q + 4 + 8 * i..q + 12 + 8 * i)?.try_into().ok()?);
        }
        (values.iter().all(|v| v.is_finite()) && values[3] > 0.0 && values[3] < 1e4).then_some((class, values))
    })
}

/// Resolve the straight supports of corner cells around an inscribed circle.
/// A trimmed edge may have no separate sketch curve record. The stored bounds
/// and straight supports must uniquely identify every selected cell.
pub(super) fn round_corner_regions(sk: &Sketch, regions: &[Region], bounds: &[[f64; 4]]) -> Option<Vec<Region>> {
    if regions.len() != 4 || bounds.len() != 4 { return None; }
    let circle_regions: Vec<_> = regions.iter().enumerate().filter(|(_, r)|
        r.len() == 1 && r[0].0.starts_with('c') && r[0].1 == Some("inside")).collect();
    let [(ci, region)] = circle_regions[..] else { return None };
    let circle = &region[0].0;
    let n = circle.strip_prefix('c')?.parse::<usize>().ok()?.checked_sub(1)?;
    let &(center, radius) = sk.circles.get(n)?;
    let &(cx, cy) = sk.points.get(&center)?;
    if radius <= 0.0 { return None; }
    let tol = 1e-9_f64.max(radius * 1e-6);
    let near = |a: f64, b: f64| (a - b).abs() <= tol;
    let mut results = Vec::new();
    for ((axes, origin), _) in &sk.planes {
        let local: Vec<_> = bounds.iter().map(|b| {
            let d = [b[0] - origin[0], b[1] - origin[1], b[2] - origin[2]];
            let dot = |u: [f64; 3]| u.iter().zip(d).map(|(a, b)| a * b).sum::<f64>();
            (dot(axes[0]), dot(axes[1]), dot(axes[2]), b[3])
        }).collect();
        if !near(local[ci].0, cx) || !near(local[ci].1, cy) || !near(local[ci].3, 2.0 * 2.0_f64.sqrt() * radius) { continue; }
        let (mut result, mut used, mut valid) = (Vec::new(), BTreeSet::new(), true);
        for (i, region) in regions.iter().enumerate() {
            let (x, y, z, r) = local[i];
            if !near(z, local[ci].2) || z.abs() > tol { valid = false; break; }
            if i == ci { result.push(vec![(circle.clone(), Some("inside"))]); continue; }
            if region.len() != 3 || !region.contains(&(circle.clone(), Some("outside")))
                || !near(r, 2.0_f64.sqrt() * radius)
                || !near((x - cx).abs(), radius / 2.0) || !near((y - cy).abs(), radius / 2.0) {
                valid = false; break;
            }
            let (sx, sy) = (if x > cx { 1 } else { -1 }, if y > cy { 1 } else { -1 });
            if !used.insert((sx, sy)) { valid = false; break; }
            let mut supports = Vec::new();
            for (axis, target, lo, hi) in [(0, cx + sx as f64 * radius, cy, cy + sy as f64 * radius),
                                          (1, cy + sy as f64 * radius, cx, cx + sx as f64 * radius)] {
                let mut candidates = Vec::new();
                for (j, &(a, b)) in sk.lines.iter().enumerate() {
                    if sk.construction.contains(&j) { continue; }
                    let (Some(pa), Some(pb)) = (sk.points.get(&a), sk.points.get(&b)) else { continue };
                    let pa = [pa.0, pa.1]; let pb = [pb.0, pb.1];
                    if !near(pa[axis], target) || !near(pb[axis], target)
                        || pa[1-axis].min(pb[1-axis]) > lo.min(hi) + tol || pa[1-axis].max(pb[1-axis]) < lo.max(hi) - tol { continue; }
                    let cross = (pb[0] - pa[0]) * (y - pa[1]) - (pb[1] - pa[1]) * (x - pa[0]);
                    candidates.push((format!("l{}", j + 1), Some(if cross > 0.0 { "left" } else { "right" })));
                }
                if candidates.len() != 1 { break; }
                supports.push(candidates.remove(0));
            }
            if supports.len() != 2 { valid = false; break; }
            let mut remaining = supports.clone();
            for (cid, side) in region {
                if cid == circle || cid.starts_with('?') { continue; }
                if let Some(n) = remaining.iter().position(|s| s == &(cid.clone(), *side)) { remaining.remove(n); }
                else { valid = false; break; }
            }
            if !valid { break; }
            let mut selected = vec![(circle.clone(), Some("outside"))];
            selected.extend(supports);
            result.push(selected);
        }
        if valid && used.len() == 3 && !results.contains(&result) { results.push(result); }
    }
    (results.len() == 1).then(|| results.remove(0))
}
