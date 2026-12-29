//! The sketch regions an extrude takes, read from its own record (as the Python `regions.py`,
//! which has the layout; see docs/clean-room.md, "Picked sketch regions").
//!
//! Nothing is guessed: a record that does not read whole, or names a curve the sketch does not
//! hold, is reported and leaves the feature as it was.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Value};

use super::sketch::{entities_numbered, Ent};
use super::{u16_at, u32_at, Feature, Sketch};
use crate::design;
use crate::edge_regions;

/// A region's outline: its curves, each with the side of it the region lies on where that is read.
pub type Region = Vec<(String, Option<&'static str>)>;

const CHOOSER: &[u8] = b"moContourChooser_c";
const CONTOUR: &[u8] = b"moOneContour_c";
const EDGE: &[u8] = b"moEdgeRef_c";
/// The longest a reference that spells out its document has been seen to be.
const WRITTEN_OUT: usize = 600;

#[derive(Clone, Debug, PartialEq)]
enum Class {
    Name(String),
    Number(u16),
}

/// (the number of the curve before, of the curve after, its own number, its own class)
type Edge = (Option<u32>, Option<u32>, u32, Class);
/// An edge as its record has it: one of the model may have no number.
type Written = (Option<u32>, Option<u32>, Option<u32>, Class);

/// The offset after class `name` at p: declared there, or given by a number.
fn after(b: &[u8], p: usize, name: &[u8]) -> Option<usize> {
    let head = b.get(p..p + 6);
    if head.is_some_and(|h| h[..2] == [0xff, 0xff] && h[2] <= 0x40 && h[3] == 0 && h[4] as usize == name.len() && h[5] == 0)
        && b.get(p + 6..p + 6 + name.len()) == Some(name) {
        return Some(p + 6 + name.len());
    }
    (*b.get(p + 1)? >= 0x80).then_some(p + 2)
}

fn zeros(b: &[u8], lo: usize, hi: usize) -> bool {
    b.get(lo..hi).is_some_and(|x| x.iter().all(|c| *c == 0))
}

/// The offset after an edge's class, where an edge reference starts at p.
fn edge_start(b: &[u8], p: usize) -> Option<usize> {
    let q = after(b, p, EDGE)?;
    let kind = matches!(b.get(q), Some(1..=3)) && matches!(b.get(q + 4), Some(0 | 1))
        || b.get(q) == Some(&4) && matches!(b.get(q + 4), Some(0..=3));
    (kind && zeros(b, q + 1, q + 4) && zeros(b, q + 5, q + 8)
        && matches!(b.get(q + 8), Some(4 | 5)) && zeros(b, q + 9, q + 12)).then_some(q)
}

fn edge_at(b: &[u8], p: usize) -> Option<usize> {
    let q = edge_start(b, p)?;
    (*b.get(q + 13)? <= 7 && zeros(b, q + 14, q + 20) && q + 36 <= b.len()).then_some(q + 36)
}

fn contour_at(b: &[u8], p: usize) -> Option<usize> {
    let q = after(b, p, CONTOUR)?;
    (*b.get(q + 1)? <= 7 && edge_start(b, q + 2).is_some()).then_some(q)
}

/// (how many regions, the offset of the first) of a choice at p that picks any.
fn chooser_at(b: &[u8], p: usize) -> Option<(usize, usize)> {
    let q = after(b, p, CHOOSER)?;
    (*b.get(q)? > 0 && *b.get(q + 1)? == 0 && contour_at(b, q + 2).is_some()).then(|| (b[q] as usize, q + 2))
}

/// The offset after the vertex an edge can carry, which ends `02 00*11`, a reference following.
fn vertex_end(b: &[u8], p: usize) -> Option<usize> {
    let q = p + 12;
    let named = |q: usize| b.get(q..q + 9).is_some_and(|x| x[..2] == [0xff, 0xff] && x[2] <= 0x40 && x[3] == 0
        && (4..=0x40).contains(&x[4]) && x[5] == 0 && x[6..8] == *b"mo");
    if b.get(p) != Some(&2) {
        return None;
    }
    (zeros(b, p + 1, q) && ((b.get(q + 1).is_some_and(|c| *c >= 0x80) && zeros(b, q + 2, q + 4)) || named(q))).then_some(q)
}

/// The same for a vertex on a full circle, which ends `02 00*7`, a reference's two classes following.
fn round_vertex_end(b: &[u8], p: usize) -> Option<usize> {
    let q = p + 8;
    (b.get(p) == Some(&2) && zeros(b, p + 1, q) && b.get(q + 1).is_some_and(|c| *c >= 0x80) && zeros(b, q + 2, q + 4)
        && b.get(q + 5).is_some_and(|c| *c >= 0x80)).then_some(q)
}

/// `at` at p, or where `within` allows it at the first offset after p that it matches.
fn search(b: &[u8], p: usize, within: usize, at: fn(&[u8], usize) -> Option<usize>) -> Option<usize> {
    if within == 0 {
        return at(b, p);
    }
    let end = (p + within).min(b.len());
    (p..end).find_map(|k| at(&b[..end], k))
}

fn class_at(b: &[u8], p: usize) -> Option<(Class, usize)> {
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
fn reference(b: &[u8], p: usize, sketches: &BTreeSet<u32>, known: Option<(u32, u32)>) -> Option<(Class, (u32, u32), Option<u32>, usize)> {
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
fn contour(b: &[u8], p: usize, sketches: &BTreeSet<u32>, mut known: Option<(u32, u32)>) -> Option<(Vec<Edge>, (u32, u32), usize)> {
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
fn indexed_vertex(b: &[u8], p: usize, sketches: &BTreeSet<u32>, known: Option<(u32, u32)>) -> Option<usize> {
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
fn model_edge(b: &[u8], p: usize, sketches: &BTreeSet<u32>, known: Option<(u32, u32)>) -> Option<usize> {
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
fn joined(edges: Vec<Written>) -> Option<Vec<Edge>> {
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
fn region_bound(b: &[u8], p: usize) -> Option<(Class, [f64; 4])> {
    if b.get(p..p + 6)? != [0, 0, 0, 0, 1, 0] { return None; }
    let (class, q) = class_at(b, p + 6)?;
    if b.get(q..q + 4)? != [1, 0, 0, 0] { return None; }
    let mut values = [0.0; 4];
    for (i, v) in values.iter_mut().enumerate() {
        *v = f64::from_le_bytes(b.get(q + 4 + 8 * i..q + 12 + 8 * i)?.try_into().ok()?);
    }
    (values.iter().all(|v| v.is_finite()) && values[3] > 0.0).then_some((class, values))
}

/// Resolve the straight supports of corner cells around an inscribed circle.
/// A trimmed edge may have no separate sketch curve record. The stored bounds
/// and straight supports must uniquely identify every selected cell.
fn round_corner_regions(sk: &Sketch, regions: &[Region], bounds: &[[f64; 4]]) -> Option<Vec<Region>> {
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

fn picked_contours(b: &[u8], start: usize, end: usize, sketches: &BTreeSet<u32>) -> Option<Result<(u32, Vec<Vec<Edge>>, Vec<[f64; 4]>), String>> {
    let within = &b[..end.min(b.len())];
    // (the sketch's own list of its regions reads alike, a u32 from 100000 where the choice has its
    // class and the count; it lies before the class is declared, or is told by that number)
    let declared = memchr::memmem::find(b, CHOOSER).map_or(0, |at| at.saturating_sub(6));
    let listed = |k: usize| b[k..k + 2] != [0xff, 0xff] && (100_000..101_000).contains(&u32_at(b, k));
    let (mut last, mut k) = (None, start.max(declared));
    while k < within.len() {
        if let Some(got) = chooser_at(within, k).filter(|_| !listed(k)) {
            last = Some(got);
            k = got.1;
        } else {
            k += 1;
        }
    }
    let (count, mut p) = last?;
    let (mut known, mut out, mut bounds) = (None, Vec::new(), Vec::new());
    for n in 0..count {
        let Some((edges, at, next)) = search(b, p, if n == 0 { 0 } else { 200 }, contour_at).and_then(|q| contour(b, q, sketches, known)) else {
            return Some(Err(format!("region {} of its record does not read", n + 1)));
        };
        (known, p) = (Some(at), next);
        out.push(edges);
        bounds.push(region_bound(b, p));
    }
    let bounds: Vec<_> = bounds.into_iter().collect::<Option<Vec<_>>>()
        .filter(|xs| xs.iter().all(|x| x.0 == xs[0].0)).unwrap_or_default().into_iter().map(|x| x.1).collect();
    Some(Ok((known?.0, out, bounds)))
}

/// Where the class that ends at p starts, as its number or as the declaration of `name`.
fn class_before(b: &[u8], p: usize, name: &[u8]) -> Option<usize> {
    let declared = p.checked_sub(name.len() + 6)?;
    if b[declared + 6..p] == *name && b[declared..declared + 2] == [0xff, 0xff] {
        return Some(declared);
    }
    (b[p - 1] >= 0x80).then_some(p - 2)
}

/// Whether the list of outlines whose first has its count at p picks none of them, whichever are
/// named, only the sketch they belong to: `<u16 kind> <suObArray class> <u16 count> <moSketchChain_c class>`
/// goes before it, and the kind is 2 there, 1 where it picks the outlines.
fn whole_sketch(b: &[u8], p: usize) -> bool {
    let kind = || {
        let count = class_before(b, p, b"moSketchChain_c")?.checked_sub(2)?;
        class_before(b, count, b"suObArray")?.checked_sub(2)
    };
    kind().is_some_and(|k| u16_at(b, k) == 2)
}

/// The outlines picked in b[start..end], in order, each as the segment numbers it is named by; none
/// where the list only names the sketch they belong to.
fn picked_outlines(b: &[u8], start: usize, end: usize) -> Vec<Vec<u32>> {
    // The records can be written in a different order from their list positions.
    let (mut by_position, mut p, end) = (BTreeMap::new(), start, end.min(b.len()));
    while p + 22 <= end {
        let x = &b[p..p + 22];
        if x[..2] == [1, 0] && x[4..10] == [0, 0, 1, 0, 0, 0] && x[10..] == [0xff; 12] {
            let position = u16_at(b, p + 2) as usize;
            // (the count is where a longer or shorter list would have the high half of a number: 0)
            for n in 1..4096.min((p - start).saturating_sub(4) / 4 + 1) {
                let at = p - 4 * n;
                if u16_at(b, at - 2) as usize == n {
                    if position == 0 && whole_sketch(b, at - 2) {
                        return Vec::new();
                    }
                    by_position.entry(position).or_insert_with(|| (0..n).map(|k| u32_at(b, at + 4 * k)).collect());
                    break;
                }
                if b[at + 2..at + 4] != [0, 0] {
                    break;
                }
            }
            p += 22;
        } else {
            p += 1;
        }
    }
    (0..).map_while(|position| by_position.remove(&position)).collect()
}

/// The edges of a region as closed runs, each edge naming the ones before and after it. An outline
/// and the holes in it can also be written as one run, going from each to the next and back: its
/// edges name no neighbour on one side at least, and each curve there is a whole loop of its own.
fn rings(edges: &[Edge]) -> Option<Vec<Vec<&Edge>>> {
    if edges.iter().any(|e| e.0.is_none() != e.1.is_none()) {
        let (joined, mut rest): (Vec<&Edge>, Vec<&Edge>) = edges.iter().partition(|e| e.0.is_none() || e.1.is_none());
        // (a loop other curves touch is written in pieces, some between two of its own)
        rest.retain(|e| !joined.iter().any(|x| x.2 == e.2));
        let mut seen = BTreeSet::new();
        let mut out: Vec<Vec<&Edge>> = joined.into_iter().filter(|e| seen.insert(e.2)).map(|e| vec![e]).collect();
        if !rest.is_empty() {
            out.extend(closed_runs(&rest)?);
        }
        return Some(out);
    }
    closed_runs(&edges.iter().collect::<Vec<_>>())
}

/// A long loop can be written without its last piece, a stretch of the curve before its first
/// edge and after its last: the edges with that piece added (its side as the curve's other
/// stretches have it). None where the edges close as written, or nothing says what is missing.
fn with_closing_edge(edges: &[Edge]) -> Option<Vec<Edge>> {
    let (first, last) = (edges.first()?, edges.last()?);
    let missing = first.0.filter(|&n| last.1 == Some(n) && n != first.2 && n != last.2)?;
    if rings(edges).is_some() {
        return None;
    }
    let class = edges.iter().find(|e| e.2 == missing)?.3.clone();
    let mut out = edges.to_vec();
    out.push((Some(last.2), Some(first.2), missing, class));
    rings(&out).is_some().then_some(out)
}

fn closed_runs<'a>(edges: &[&'a Edge]) -> Option<Vec<Vec<&'a Edge>>> {
    let (mut out, mut run): (Vec<Vec<&Edge>>, Vec<&Edge>) = (Vec::new(), Vec::new());
    for (n, &edge) in edges.iter().enumerate() {
        if run.last().is_some_and(|x| (Some(x.2), x.1) != (edge.0, Some(edge.2))) {
            return None;
        }
        run.push(edge);
        let own = Some(edge.2);
        let next = edges.get(n + 1).map_or((None, None), |x| (x.0, Some(x.2)));
        let closed = if run.len() == 1 {
            // a circle on its own has itself, or nothing, for neighbours
            (edge.0.is_none() || edge.0 == own) && (edge.1.is_none() || edge.1 == own) && next != (own, own)
        } else {
            // (two curves can meet more than once: go on while the edges do)
            (own, edge.1) == (run[0].0, Some(run[0].2)) && next != (own, edge.1)
        };
        if closed {
            out.push(std::mem::take(&mut run));
        }
    }
    (run.is_empty() && !out.is_empty()).then_some(out)
}

/// The side each class in the regions' edges stands for. A class is a number after its
/// declaration, given out in the order the classes are declared in the file.
fn side_classes(b: &[u8], contours: &[Vec<Edge>]) -> Vec<(Class, &'static str)> {
    let names = [("right", "moSegmLeftTrimEdgeIdRep_c"), ("left", "moSegmRightTrimEdgeIdRep_c")];
    let mut declared: Vec<(usize, &'static str)> = names.iter()
        .filter_map(|(side, name)| memchr::memmem::find(b, name.as_bytes()).map(|at| (at, *side))).collect();
    declared.sort_unstable();
    let used: BTreeSet<u16> = contours.iter().flatten().filter_map(|e| if let Class::Number(n) = e.3 { Some(n) } else { None }).collect();
    let mut out: Vec<(Class, &'static str)> = names.iter().map(|(side, name)| (Class::Name((*name).into()), *side)).collect();
    if used.len() == declared.len() {
        out.extend(used.into_iter().zip(declared).map(|(n, (_, side))| (Class::Number(n), side)));
    }
    out
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

type Point = (u32, f64, f64, bool);
/// A curve record: (first end, last end, tail), whether it is drawn anticlockwise.
type Record = (u16, u16, [u16; 6], bool);

/// The one curve of the sketch a curve record is, and whether the record runs along it (for an arc
/// or a circle: anticlockwise, as SolidCraft's do). A curve the handles do not give is added: the
/// record has all of it, its ends and centre being points of the sketch.
fn curve(sk: &mut Sketch, record: &Record, points: &[Point]) -> Option<(char, usize, bool)> {
    let &(a, c, tail, anticlockwise) = record;
    let at = |n: u16| points.get(n as usize).filter(|x| x.3).map(|x| (x.1, x.2));
    let (pa, pc, centre) = (at(a)?, at(c)?, at(tail[0]));
    let round = tail[1] == 0xFFFE;
    let whole = dist(pa, pc) < 1e-7;
    let p = &sk.points;
    let near = |pid: u32, q: (f64, f64)| p.get(&pid).is_some_and(|x| dist(*x, q) < 1e-7);
    let ends = |u: u32, v: u32| near(u, pa) && near(v, pc);
    let found: Vec<(char, usize, bool)> = match (round, centre) {
        (false, _) => sk.lines.iter().enumerate().filter(|(_, x)| ends(x.0, x.1) || ends(x.1, x.0)).map(|(n, x)| ('l', n, ends(x.0, x.1))).collect(),
        (true, None) => Vec::new(),
        (true, Some(m)) if whole => sk.circles.iter().enumerate()
            .filter(|(_, x)| near(x.0, m) && (dist(pa, m) - x.1).abs() < 1e-7).map(|(n, _)| ('c', n, anticlockwise)).collect(),
        (true, Some(m)) => sk.arcs.iter().enumerate()
            .filter(|(_, x)| near(x.2, m) && (ends(x.0, x.1) || ends(x.1, x.0))).map(|(n, _)| ('a', n, anticlockwise)).collect(),
    };
    if super::splines::is_record(&tail) {
        let found: Vec<_> = sk.splines.iter().enumerate().map(|(n, f)| (n, f[0], f[f.len() - 1]))
            .filter(|x| ends(x.1, x.2) || ends(x.2, x.1)).map(|x| ('s', x.0, near(x.1, pa))).collect();
        return (found.len() == 1).then(|| found[0]);
    }
    if let (true, [('a', m, _), ('a', n, _)]) = (round && !whole, &found[..]) {      // the two parts of one circle
        // (each runs from the end the other ends at)
        let part = part_of_circle(sk, *m, *n, if anticlockwise { pa } else { pc })?;
        return Some(('a', part, anticlockwise));
    }
    if !found.is_empty() {
        return (found.len() == 1).then(|| found[0]);
    }
    let id = |n: u16| points.get(n as usize).map(|x| x.0);
    let (ia, ic) = (id(a)?, id(c)?);
    if !near(ia, pa) || !near(ic, pc) {
        return None;
    }
    if !round {
        if whole {
            return None;
        }
        sk.lines.push((ia, ic));
        return Some(('l', sk.lines.len() - 1, true));
    }
    let (m, im) = (centre?, id(tail[0])?);
    if !near(im, m) || dist(pa, m) < 1e-7 {
        return None;
    }
    if whole {
        sk.circles.push((im, dist(pa, m)));
        return Some(('c', sk.circles.len() - 1, anticlockwise));
    }
    sk.arcs.push((ia, ic, im));
    Some(('a', sk.arcs.len() - 1, anticlockwise))
}

/// Which of the arcs m and n, between the same ends round the same centre, is drawn anticlockwise
/// from `start`. Where neither is settled yet, m starts at its first end and n at the other.
fn part_of_circle(sk: &mut Sketch, m: usize, n: usize, start: (f64, f64)) -> Option<usize> {
    let apart = |x: u32, y: u32| dist(sk.points[&x], sk.points[&y]) > 1e-7;
    let (of_m, of_n) = ([sk.arcs[m].0, sk.arcs[m].1], [sk.arcs[n].0, sk.arcs[n].1]);
    let first = sk.arc_starts.get(&m).copied().or_else(|| {
        let other = *sk.arc_starts.get(&n)?;
        of_m.into_iter().find(|p| apart(*p, other))
    }).unwrap_or(of_m[0]);
    let last = of_n.into_iter().find(|p| apart(*p, first))?;
    let from_first = dist(sk.points[&first], start) < 1e-7;
    sk.arc_starts.insert(m, first);
    sk.arc_starts.insert(n, last);
    Some(if from_first { m } else { n })
}

/// Why regions are left out where the sketch lacks one of their curves.
const NO_CURVE: &str = "a region has a curve the sketch does not";

/// The box round a region's curves, each taken whole.
fn extent(sk: &Sketch, region: &Region) -> [f64; 4] {
    let mut out = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut add = |x: f64, y: f64, r: f64| {
        out = [out[0].min(x - r), out[1].min(y - r), out[2].max(x + r), out[3].max(y + r)];
    };
    for (id, _) in region.iter().filter(|(id, _)| !id.starts_with('?')) {
        let n = id[1..].parse::<usize>().unwrap_or(1) - 1;
        match id.as_bytes()[0] {
            b'c' => { let (m, r) = sk.circles[n]; let p = sk.points[&m]; add(p.0, p.1, r); }
            b'l' => for pid in [sk.lines[n].0, sk.lines[n].1] { let p = sk.points[&pid]; add(p.0, p.1, 0.0); },
            b's' => for (x, y) in super::splines::outline(sk, n) { add(x, y, 0.0); },
            _ => {
                let (a, c) = design::arc_ends_at(sk, n);
                let (m, a, c) = (sk.points[&sk.arcs[n].2], sk.points[&a], sk.points[&c]);
                add(a.0, a.1, 0.0);
                add(c.0, c.1, 0.0);
                // where it goes furthest out between its ends
                let (r, first) = (dist(a, m), (a.1 - m.1).atan2(a.0 - m.0));
                let turn = |to: f64| (to - first).rem_euclid(std::f64::consts::TAU);
                let sweep = turn((c.1 - m.1).atan2(c.0 - m.0));
                for (k, (dx, dy)) in [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)].into_iter().enumerate() {
                    if turn(k as f64 * std::f64::consts::FRAC_PI_2) < sweep {
                        add(m.0 + r * dx, m.1 + r * dy, 0.0);
                    }
                }
            }
        }
    }
    out
}

/// (The sketch, the outline of each region), or why not. `source` is the sketch the record names
/// and `own` the one the extrude has, where a sketch used twice was read as two. The sketch comes
/// back with any curve the regions need that the handles did not give, and with none of them
/// construction: a region of the record is bounded by it. A region's inner outlines are left out:
/// SolidCraft takes what lies inside a region as its holes. `picked` are the outlines picked
/// whole besides, by their curves. An empty reason where they are all the sketch has.
fn picked_regions(b: &[u8], source: &Sketch, start: usize, contours: &[Vec<Edge>], own: &Sketch, picked: &[Vec<u32>]) -> Result<(Sketch, Vec<Region>), String> {
    let mut sk = own.clone();
    let (points, by_number) = numbered(b, start, source.end);
    let sides = side_classes(b, contours);
    let mut curves: BTreeMap<u32, (char, usize, bool)> = BTreeMap::new();
    for edge in contours.iter().flatten() {
        if curves.contains_key(&edge.2) {
            continue;
        }
        let record = by_number.get(&edge.2).filter(|x| x.len() == 1).map(|x| x[0]);
        let Some((record, got)) = record.and_then(|x| Some((x, curve(&mut sk, &x, &points)?))) else {
            // (an edge of the body the sketch lies on, or a curve drawn again since)
            curves.insert(edge.2, ('?', edge.2 as usize, true));
            continue;
        };
        curves.insert(edge.2, got);
        match got.0 {
            'l' => { sk.construction.remove(&got.1); }
            'c' => { sk.construction_circles.remove(&got.1); }
            's' => { sk.construction_splines.remove(&got.1); }
            _ => {
                sk.construction_arcs.remove(&got.1);
                sk.arc_construction.remove(&got.1);
                // the way round it is drawn
                let first = arc_start(&sk, got.1, &record, &points);
                sk.arc_starts.insert(got.1, first);
            }
        }
    }
    let mut out = Vec::new();
    for edges in contours {
        let whole = with_closing_edge(edges);
        let edges = whole.as_deref().unwrap_or(edges);
        let runs = rings(edges).ok_or("a region's edges do not close")?;
        let mut outlines: Vec<Region> = Vec::new();
        for run in runs {
            let mut outline: Region = Vec::new();
            for edge in run {
                let (kind, n, along) = curves[&edge.2];
                let left = sides.iter().find(|(c, _)| *c == edge.3).map(|(_, side)| (*side == "left") == along);
                let side = left.filter(|_| !matches!(kind, '?' | 's')).map(|left| match (kind, left) {
                    ('l', true) => "left",
                    ('l', false) => "right",
                    (_, true) => "inside",
                    (_, false) => "outside",
                });
                let item = (if kind == '?' { format!("?{n}") } else { format!("{kind}{}", n + 1) }, side);
                if outline.last() != Some(&item) {
                    outline.push(item);
                }
            }
            if outline.len() > 1 && outline.first() == outline.last() {
                outline.pop();
            }
            outlines.push(outline);
        }
        let edges = |r: &Region| r.iter().filter(|(id, _)| id.starts_with('?')).count();
        if let Some(n) = outlines.iter().position(|r| edges(r) == r.len()) {      // (all round it: an edge of the body)
            outlines.swap(0, n);
        } else if outlines.len() > 1 {
            let boxes: Vec<[f64; 4]> = outlines.iter().map(|r| extent(&sk, r)).collect();
            let outer: Vec<usize> = (0..boxes.len()).filter(|&n| boxes.iter().enumerate().all(|(m, y)| {
                let x = &boxes[n];
                m == n || (x[0] < y[0] && x[1] < y[1] && x[2] > y[2] && x[3] > y[3])
            })).collect();
            if outer.len() != 1 {
                return Err("a region's outer outline is not clear".into());
            }
            outlines.swap(0, outer[0]);
        }
        out.push(outlines.swap_remove(0));
    }
    let mut whole: Vec<Region> = Vec::new();
    let names = |r: &Region| r.iter().map(|(c, _)| c.clone()).collect::<BTreeSet<_>>();
    for named in picked {
        if !named.iter().any(|number| by_number.contains_key(number)) {
            continue;
        }
        let not_clear = || "a picked outline is not clear".to_string();
        let mut ids = BTreeSet::new();
        for number in named {
            let record = *by_number.get(number).filter(|x| x.len() == 1).ok_or_else(not_clear)?.first().unwrap();
            let (kind, n, _) = curve(&mut sk, &record, &points).ok_or_else(not_clear)?;
            ids.insert(format!("{kind}{}", n + 1));
        }
        let mut loops: Vec<Vec<String>> = design::loops(&sk).into_iter().map(|(loop_ids, _)| loop_ids).filter(|x| {
            let x: BTreeSet<String> = x.iter().cloned().collect();
            ids.is_subset(&x) && (named.len() == 1 || ids == x)
        }).collect();
        if loops.len() != 1 {
            return Err(not_clear());
        }
        whole.push(loops.remove(0).into_iter().map(|c| { let side = c.starts_with('c').then_some("inside"); (c, side) }).collect());
    }
    if !whole.is_empty() && contours.is_empty() {
        let all: BTreeSet<BTreeSet<String>> = design::loops(&sk).into_iter().map(|(ids, _)| ids.into_iter().collect()).collect();
        if whole.iter().map(names).collect::<BTreeSet<_>>() == all {
            return Err(String::new());
        }
    }
    let boxes: Vec<[f64; 4]> = whole.iter().map(|r| extent(&sk, r)).collect();
    if boxes.iter().any(|x| boxes.iter().any(|y| x[0] < y[0] && x[1] < y[1] && x[2] > y[2] && x[3] > y[3])) {
        return Err("a picked outline may be a hole in another".into());
    }
    // a picked outline is filled: the loops inside it go with it (a region's record names its holes' outline
    // only by leaving them out, so those are not filled)
    let loops: Vec<Region> = design::loops(&sk).into_iter()
        .map(|(ids, _)| ids.into_iter().map(|c| { let side = c.starts_with('c').then_some("inside"); (c, side) }).collect()).collect();
    for x in &boxes {
        for inner in &loops {
            let y = extent(&sk, inner);
            if x[0] < y[0] && x[1] < y[1] && x[2] > y[2] && x[3] > y[3] {
                whole.push(inner.clone());
            }
        }
    }
    for region in whole {
        if out.iter().all(|r| names(r) != names(&region)) {
            out.push(region);
        }
    }
    if out.is_empty() {
        return Err("its picked outlines are gone".into());
    }
    Ok((sk, out))
}

/// The sketch `sk`, a second reading of `source`, with what either has as construction: a sketch used
/// again has few of its curve records the second time. None where their curves differ.
fn with_construction_of(sk: &Sketch, source: &Sketch) -> Option<Sketch> {
    let (mut a, mut b) = (sk.clone(), source.clone());
    // (the lines another feature's regions added to the first reading, on the same points)
    let added = source.lines.get(a.lines.len()..).unwrap_or_default();
    if added.iter().all(|l| a.points.contains_key(&l.0) && a.points.contains_key(&l.1)) {
        a.lines.extend_from_slice(added);
    }
    let arcs: BTreeSet<usize> = [&sk.construction_arcs, &sk.arc_construction, &source.construction_arcs, &source.arc_construction].into_iter().flatten().copied().collect();
    for s in [&mut a, &mut b] {
        s.construction = sk.construction.union(&source.construction).copied().collect();
        s.construction_circles = sk.construction_circles.union(&source.construction_circles).copied().collect();
        s.construction_arcs = arcs.clone();
        s.construction_splines = sk.construction_splines.union(&source.construction_splines).copied().collect();
    }
    same_curves(&a, &b).then_some(a)
}

/// Whether two readings of a sketch hold the same curves in the same places.
fn same_curves(a: &Sketch, b: &Sketch) -> bool {
    let same = |x: u32, y: u32| matches!((a.points.get(&x), b.points.get(&y)), (Some(p), Some(q)) if dist(*p, *q) < 1e-8);
    let drawn = |s: &Sketch| -> BTreeSet<usize> { s.construction_arcs.union(&s.arc_construction).copied().collect() };
    a.lines.len() == b.lines.len() && a.arcs.len() == b.arcs.len() && a.circles.len() == b.circles.len()
        && a.lines.iter().zip(&b.lines).all(|(x, y)| same(x.0, y.0) && same(x.1, y.1))
        && a.arcs.iter().zip(&b.arcs).all(|(x, y)| same(x.0, y.0) && same(x.1, y.1) && same(x.2, y.2))
        && a.circles.iter().zip(&b.circles).all(|(x, y)| same(x.0, y.0) && (x.1 - y.1).abs() < 1e-8)
        && a.splines.len() == b.splines.len() && a.construction_splines == b.construction_splines
        && a.splines.iter().zip(&b.splines).all(|(x, y)| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(*p, *q)))
        && a.construction == b.construction && a.construction_circles == b.construction_circles && drawn(a) == drawn(b)
}

/// A sketch's point records, and its curve records by segment number.
fn numbered(b: &[u8], start: usize, end: usize) -> (Vec<Point>, HashMap<u32, Vec<Record>>) {
    let (records, numbers) = entities_numbered(b, start, end);
    let mut points: Vec<Point> = Vec::new();
    let mut by_number: HashMap<u32, Vec<Record>> = HashMap::new();
    let mut numbers = numbers.into_iter();
    for x in &records {
        match x {
            Ent::P(id, x, y, located) => points.push((*id, *x, *y, *located)),
            Ent::S(_, a, c, _, tail) | Ent::E(a, c, tail) => if let Some((number, anticlockwise)) = numbers.next() {
                by_number.entry(number).or_default().push((*a, *c, *tail, anticlockwise));
            },
        }
    }
    (points, by_number)
}

/// The end of arc n it is drawn from anticlockwise, as its curve record says.
fn arc_start(sk: &Sketch, n: usize, record: &Record, points: &[Point]) -> u32 {
    let from = points[if record.3 { record.0 } else { record.1 } as usize];
    let (u, v, _) = sk.arcs[n];
    let far = |pid: u32| dist(sk.points[&pid], (from.1, from.2));
    if far(v) < far(u) { v } else { u }
}

/// The sketch's curves its chain record names, in order (`Sketch::chain`), where each runs on from
/// the one before; empty where one is not in the sketch, or they do not join. The arcs among them
/// then run the way their records say.
fn chain_curves(b: &[u8], sk: &mut Sketch, start: usize) -> Vec<String> {
    if sk.chain.is_empty() {
        return Vec::new();
    }
    let (points, by_number) = numbered(b, start, sk.end);
    let (mut trial, mut starts) = (sk.clone(), Vec::new());
    let (mut out, mut before): (Vec<String>, Option<[(f64, f64); 2]>) = (Vec::new(), None);
    for number in &sk.chain {
        let Some([record]) = by_number.get(number).filter(|_| *number != 0).map(Vec::as_slice) else { return Vec::new() };
        let Some((kind, n, _)) = curve(&mut trial, record, &points) else { return Vec::new() };
        let id = format!("{kind}{}", n + 1);
        let ends = [record.0, record.1].map(|n| (points[n as usize].1, points[n as usize].2));
        if out.contains(&id) || before.is_some_and(|x| !x.iter().any(|p| ends.iter().any(|q| dist(*p, *q) < 1e-7))) {
            return Vec::new();
        }
        before = Some(ends);
        out.push(id);
        if kind == 'a' {
            starts.push((n, arc_start(&trial, n, record, &points)));
        }
    }
    let drawn = |s: &Sketch| (s.lines.len(), s.arcs.len(), s.circles.len());
    if drawn(&trial) != drawn(sk) {
        return Vec::new();
    }
    sk.arc_starts.extend(starts);
    out
}

/// The sketch's curves by the number their records carry, which is also the number of the side face
/// an extrude or a revolve makes from the curve. Only where one record has the number and it is one
/// curve as read; a curve drawn twice has two numbers.
fn numbered_curves(b: &[u8], sk: &mut Sketch, start: usize) -> BTreeMap<u32, String> {
    let (points, by_number) = numbered(b, start, sk.end);
    let drawn = |s: &Sketch| (s.lines.len(), s.arcs.len(), s.circles.len());
    let before = drawn(sk);
    let mut out: BTreeMap<u32, String> = BTreeMap::new();
    for (&number, got) in by_number.iter().filter(|(n, got)| **n != 0 && got.len() == 1) {
        let found = curve(sk, &got[0], &points);
        if drawn(sk) != before { // a curve the handles did not give
            sk.lines.truncate(before.0);
            sk.arcs.truncate(before.1);
            sk.circles.truncate(before.2);
        } else if let Some((kind, n, _)) = found {
            out.insert(number, format!("{kind}{}", n + 1));
        }
    }
    out
}

/// Lines every record of which says construction (its flag is 0) are construction lines.
fn mark_construction(b: &[u8], sk: &mut Sketch, start: usize) {
    let (records, _) = entities_numbered(b, start, sk.end);
    let points: Vec<Option<(f64, f64)>> = records.iter().filter_map(|x| if let Ent::P(_, x, y, located) = x { Some(located.then_some((*x, *y))) } else { None }).collect();
    let at = |n: u16| points.get(n as usize).copied().flatten();
    let drawn: Vec<_> = records.iter().filter_map(|x| match x {
        Ent::S(_, a, c, flag, tail) if tail[1] != 0xFFFE => Some((at(*a)?, at(*c)?, *flag)),
        _ => None,
    }).collect();
    for (n, line) in sk.lines.iter().enumerate() {
        let (Some(&u), Some(&v)) = (sk.points.get(&line.0), sk.points.get(&line.1)) else { continue };
        let near = |p, q| dist(p, q) < 1e-7;
        let mut flags = drawn.iter().filter(|(p, q, _)| near(u, *p) && near(v, *q) || near(u, *q) && near(v, *p)).map(|x| x.2).peekable();
        if flags.peek().is_some() && flags.all(|flag| flag == 0) {
            sk.construction.insert(n);
        }
    }
}

/// Take an arc whose centre can be either of two points (`Sketch::alt_centres`) as its own record
/// draws it: the record has its centre, and is taken where that is as far from both ends.
fn settle_centres(b: &[u8], sk: &mut Sketch, start: usize) {
    if sk.alt_centres.is_empty() {
        return;
    }
    let (points, by_number) = numbered(b, start, sk.end);
    let at = |n: u16| points.get(n as usize).filter(|x| x.3).map(|x| (x.1, x.2));
    for n in sk.alt_centres.keys().copied().collect::<Vec<_>>() {
        let arc = sk.arcs[n];
        let (Some(&u), Some(&v)) = (sk.points.get(&arc.0), sk.points.get(&arc.1)) else { continue };
        let mut said: BTreeMap<u16, (f64, f64)> = BTreeMap::new();
        for &(a, c, tail, _) in by_number.values().flatten().filter(|x| x.2[1] == 0xFFFE) {
            let (Some(pa), Some(pc), Some(m)) = (at(a), at(c), at(tail[0])) else { continue };
            let same = |p, q| dist(p, u) < 1e-7 && dist(q, v) < 1e-7;
            if (same(pa, pc) || same(pc, pa)) && dist(pa, m) > 1e-7 && (dist(pa, m) - dist(pc, m)).abs() < 1e-7 {
                said.insert(tail[0], m);
            }
        }
        let [(place, m)] = said.into_iter().collect::<Vec<_>>()[..] else { continue };
        let pid = sk.points.iter().find(|(_, q)| dist(**q, m) < 1e-7).map_or(points[place as usize].0, |(p, _)| *p);
        if sk.points.get(&pid).is_some_and(|q| dist(*q, m) >= 1e-7) {
            continue;
        }
        sk.points.insert(pid, m);
        sk.arcs[n].2 = pid;
        sk.alt_centres.shift_remove(&n);
    }
}

/// Take a circle for the arc it is: no record draws it, and one arc's record round the same
/// centre made a face and is not in the sketch.
fn circles_to_arcs(b: &[u8], sk: &mut Sketch, start: usize) {
    if sk.circles.is_empty() {
        return;
    }
    let (records, numbers) = entities_numbered(b, start, sk.end);
    let points: Vec<Point> = records.iter().filter_map(|x| if let Ent::P(id, x, y, located) = x { Some((*id, *x, *y, *located)) } else { None }).collect();
    let at = |n: u16| points.get(n as usize).filter(|x| x.3).map(|x| (x.1, x.2));
    let same = |p, q| dist(p, q) < 1e-7;
    // (whether it made a face, the record, its ends, its centre)
    let rounds: Vec<_> = records.iter().filter(|x| !matches!(x, Ent::P(..))).zip(numbers).filter_map(|(x, (number, anticlockwise))| {
        let (a, c, flag, tail) = match x {
            Ent::S(_, a, c, flag, tail) => (*a, *c, *flag, *tail),
            Ent::E(a, c, tail) => (*a, *c, 1, *tail),
            Ent::P(..) => return None,
        };
        (tail[1] == 0xFFFE).then_some(())?;
        Some((number != 0 && flag != 0, (a, c, tail, anticlockwise), at(a)?, at(c)?, at(tail[0])?))
    }).collect();
    for n in (0..sk.circles.len()).rev() {
        let (pid, radius) = sk.circles[n];
        let Some(&middle) = sk.points.get(&pid).filter(|_| !sk.construction_circles.contains(&n)) else { continue };
        let here = || rounds.iter().filter(move |x| same(x.4, middle));
        if here().any(|x| same(x.2, x.3) && (dist(x.2, x.4) - radius).abs() < 1e-7) {
            continue;
        }
        let known = |p: (f64, f64), q: (f64, f64)| sk.arcs.iter().any(|(u, v, w)| match (sk.points.get(u), sk.points.get(v), sk.points.get(w)) {
            (Some(&u), Some(&v), Some(&w)) => same(w, middle) && (same(u, p) && same(v, q) || same(u, q) && same(v, p)),
            _ => false,
        });
        let left: Vec<_> = here().filter(|x| x.0 && !same(x.2, x.3) && !known(x.2, x.3)).collect();
        let [one] = left[..] else { continue };
        let before = sk.arcs.len();
        if curve(sk, &one.1, &points).is_none() || sk.arcs.len() == before {
            continue;
        }
        let from = arc_start(sk, before, &one.1, &points);
        sk.arc_starts.insert(before, from);
        sk.circles.remove(n);
        sk.construction_circles = sk.construction_circles.iter().map(|&i| if i > n { i - 1 } else { i }).collect();
        for id in sk.curve_of.values_mut() {
            let Some(k) = id.strip_prefix('c').and_then(|k| k.parse::<usize>().ok()) else { continue };
            if k == n + 1 {
                *id = format!("a{}", before + 1);
            } else if k > n + 1 {
                *id = format!("c{}", k - 1);
            }
        }
    }
}

/// The circles with two or more whole records, none of which made a face. The profile may be
/// meant without them, so the rebuild tries that too.
fn twice_circles(b: &[u8], sk: &Sketch, start: usize) -> BTreeSet<usize> {
    if sk.circles.is_empty() {
        return BTreeSet::new();
    }
    let (records, numbers) = entities_numbered(b, start, sk.end);
    let points: Vec<Point> = records.iter().filter_map(|x| if let Ent::P(id, x, y, located) = x { Some((*id, *x, *y, *located)) } else { None }).collect();
    let at = |n: u16| points.get(n as usize).filter(|x| x.3).map(|x| (x.1, x.2));
    // (number, centre, radius)
    let whole: Vec<_> = records.iter().filter(|x| !matches!(x, Ent::P(..))).zip(numbers).filter_map(|(x, (number, _))| {
        let (a, c, tail) = match x {
            Ent::S(_, a, c, _, tail) => (*a, *c, *tail),
            Ent::E(a, c, tail) => (*a, *c, *tail),
            Ent::P(..) => return None,
        };
        (tail[1] == 0xFFFE).then_some(())?;
        let (a, c, centre) = (at(a)?, at(c)?, at(tail[0])?);
        (dist(a, c) < 1e-7).then(|| (number, centre, dist(a, centre)))
    }).collect();
    sk.circles.iter().enumerate().filter(|(n, &(pid, radius))| {
        let Some(&middle) = sk.points.get(&pid).filter(|_| !sk.construction_circles.contains(n)) else { return false };
        let here: Vec<_> = whole.iter().filter(|x| dist(x.1, middle) < 1e-7 && (x.2 - radius).abs() < 1e-7).collect();
        here.len() > 1 && here.iter().all(|x| x.0 == 0)
    }).map(|(n, _)| n).collect()
}

/// A circle no record draws, though its point is the one a single whole circle's record starts at:
/// its centre was guessed wrong, so it takes the record's.
fn recentre_circles(b: &[u8], sk: &mut Sketch, start: usize) {
    if sk.circles.is_empty() {
        return;
    }
    let (records, numbers) = entities_numbered(b, start, sk.end);
    let points: Vec<Point> = records.iter().filter_map(|x| if let Ent::P(id, x, y, located) = x { Some((*id, *x, *y, *located)) } else { None }).collect();
    let at = |n: u16| points.get(n as usize).filter(|x| x.3).map(|x| (x.0, (x.1, x.2)));
    let same = |p, q| dist(p, q) < 1e-7;
    // (centre's id, centre, the point the record starts at) of each whole circle that made a face
    let whole: Vec<(u32, (f64, f64), (f64, f64))> = records.iter().filter(|x| !matches!(x, Ent::P(..))).zip(numbers).filter_map(|(x, (number, _))| {
        let Ent::S(_, a, c, flag, tail) = x else { return None };
        (tail[1] == 0xFFFE && *flag != 0 && number != 0).then_some(())?;
        let (a, c, m) = (at(*a)?, at(*c)?, at(tail[0])?);
        same(a.1, c.1).then_some((m.0, m.1, a.1))
    }).collect();
    let drawn = |sk: &Sketch, x: &(u32, (f64, f64), (f64, f64))| sk.circles.iter().any(|&(pid, radius)| {
        sk.points.get(&pid).is_some_and(|m| same(*m, x.1) && (dist(x.1, x.2) - radius).abs() < 1e-7)
    });
    for n in 0..sk.circles.len() {
        let (pid, radius) = sk.circles[n];
        let Some(&middle) = sk.points.get(&pid).filter(|_| !sk.construction_circles.contains(&n)) else { continue };
        if whole.iter().any(|x| same(x.1, middle) && (dist(x.1, x.2) - radius).abs() < 1e-7) {
            continue;
        }
        let left: Vec<_> = whole.iter().filter(|x| (dist(x.2, middle) - radius).abs() < 1e-7 && !drawn(sk, x)).collect();
        let [one] = left[..] else { continue };
        if !sk.points.get(&one.0).is_some_and(|q| same(*q, one.1)) {
            continue;
        }
        sk.circles[n] = (one.0, dist(one.1, one.2));
    }
}

/// Give each extrude the regions its record picks (`Feature::regions`), the sketches of each sweep
/// the curves of their chain, and each profile its curves by number (`Sketch::numbered`).
pub(super) fn read(b: &[u8], feats: &mut [Feature]) {
    for f in feats.iter_mut().filter(|f| f.kind == "sketch") {
        let start = f.offset;
        if let Some(sk) = f.sketch.as_mut() {
            mark_construction(b, sk, start);
            settle_centres(b, sk, start);
            circles_to_arcs(b, sk, start);
            recentre_circles(b, sk, start);
            sk.twice_circles = twice_circles(b, sk, start);
        }
    }
    read_regions(b, feats);
    for k in 0..feats.len() {
        if feats[k].kind != "sketch" { continue }
        let named: BTreeSet<String> = feats.iter().filter(|g| g.profile.as_ref() == Some(&feats[k].name))
            .flat_map(|g| g.regions.iter().flatten().flatten().map(|(c, _)| c.clone())).collect();
        if let Some(sk) = feats[k].sketch.as_mut() {
            set_aside_along(sk, &named);
        }
    }
    let profiles: BTreeSet<String> = feats.iter().filter(|f| matches!(f.kind.as_str(), "boss" | "cut" | "revolve" | "revcut")).filter_map(|f| f.profile.clone()).collect();
    for name in profiles {
        let Some(f) = feats.iter_mut().rev().find(|g| g.kind == "sketch" && g.sketch.is_some() && g.name == name) else { continue };
        let start = f.offset;
        let sk = f.sketch.as_mut().unwrap();
        sk.numbered = numbered_curves(b, sk, start);
        sk.arc_senses = arc_senses(b, sk, start);
    }
}

/// `Sketch::arc_senses`: of each arc one curve record draws.
fn arc_senses(b: &[u8], sk: &Sketch, start: usize) -> BTreeSet<(u32, u32, u32)> {
    if sk.arcs.is_empty() {
        return BTreeSet::new();
    }
    let (points, by_number) = numbered(b, start, sk.end);
    let at = |n: u16| points.get(n as usize).filter(|x| x.3).map(|x| (x.1, x.2));
    let records: Vec<&Record> = by_number.values().flatten().filter(|r| r.2[1] == 0xFFFE).collect();
    sk.arcs.iter().enumerate().filter_map(|(n, &(u, v, w))| {
        let (pu, pv, pw) = (*sk.points.get(&u)?, *sk.points.get(&v)?, *sk.points.get(&w)?);
        let same = |p, q| dist(p, q) < 1e-7;
        let mut here = records.iter().filter(|r| match (at(r.0), at(r.1), at(r.2[0])) {
            (Some(a), Some(c), Some(m)) => same(m, pw) && (same(a, pu) && same(c, pv) || same(a, pv) && same(c, pu)),
            _ => false,
        });
        let record = here.next().filter(|_| here.next().is_none())?;
        let first = arc_start(sk, n, record, &points);
        Some((first, if first == u { v } else { u }, w))
    }).collect()
}

fn read_regions(b: &[u8], feats: &mut [Feature]) {
    let sketches: BTreeMap<u32, usize> = feats.iter().enumerate().filter(|(_, f)| f.kind == "sketch" && f.sketch.is_some())
        .map(|(n, f)| (f.fid, n)).collect();
    let ids: BTreeSet<u32> = sketches.keys().copied().collect();
    for k in 0..feats.len() {
        if matches!(feats[k].kind.as_str(), "sweep" | "sweepcut" | "loft" | "loftcut") {
            let own = [feats[k].profile.clone(), feats[k].path.clone()].into_iter().flatten();
            for name in own.chain(feats[k].sections.clone()).collect::<Vec<_>>() {
                let Some(n) = feats.iter().rposition(|g| g.kind == "sketch" && g.sketch.is_some() && g.name == name) else { continue };
                let start = feats[n].offset;
                let sk = feats[n].sketch.as_mut().unwrap();
                sk.chain_curves = chain_curves(b, sk, start);
            }
            continue;
        }
        let f = &feats[k];
        if !matches!(f.kind.as_str(), "boss" | "cut") || f.thin_mm.is_some() || f.selected_loops.is_some() {
            continue;
        }
        let Some(own) = feats.iter().rposition(|g| g.kind == "sketch" && g.sketch.is_some() && Some(&g.name) == f.profile.as_ref()) else { continue };
        let (mut start, mut end) = (feats.iter().map(|g| g.offset).filter(|x| *x < f.offset).max().unwrap_or(0), f.offset);
        let mut first = own;
        if feats[own].offset > f.offset {       // a copy of a sketch used before: the choice is in its own record
            start = feats[own].offset;
            first = feats[own].name.rsplit_once('<')
                .and_then(|(base, _)| feats.iter().rposition(|g| g.kind == "sketch" && g.sketch.is_some() && g.name == base)).unwrap_or(own);
            end = feats.iter().map(|g| g.offset).filter(|x| *x > start).min().unwrap_or(b.len());
        }
        let outlines = picked_outlines(b, start, end);
        let none = || (!outlines.is_empty()).then(|| Ok((feats[first].fid, Vec::new(), Vec::new())));
        let Some(got) = picked_contours(b, start, end, &ids).or_else(none) else { continue };
        let got = got.and_then(|(id, contours, bounds)| {
            let source = sketches[&id];
            let (from, to) = (feats[source].sketch.as_ref().unwrap(), feats[own].sketch.as_ref().unwrap());
            let shared = if source == own { None } else {
                Some(with_construction_of(to, from).ok_or("its regions are of another sketch")?)
            };
            let to = shared.as_ref().unwrap_or(to);
            let (sk, mut regions) = picked_regions(b, from, feats[source].offset, &contours, to, &outlines)?;
            if regions.iter().flatten().any(|(id, _)| id.starts_with('?')) {
                if let Some(resolved) = round_corner_regions(&sk, &regions, &bounds) { regions = resolved; }
            }
            // (another feature uses the sketch as it is)
            if feats.iter().filter(|g| g.profile == f.profile).count() > 1 && !same_curves(to, &sk) {
                return Err(NO_CURVE.into());
            }
            Ok((sk, regions))
        });
        match got {
            Ok((sk, regions)) if regions.iter().flatten().any(|(id, _)| id.starts_with('?')) => {
                feats[k].regions_unread = NO_CURVE.into();
                feats[k].edge_regions = Some(Box::new((sk, regions)));
            }
            Ok((mut sk, mut regions)) => {
                drop_crossed_circles(&sk, &mut regions);
                join_cut_circles(&sk, &mut regions);
                // (not where another feature takes its profile from the sketch as it is)
                if feats.iter().filter(|g| g.profile == feats[k].profile).count() == 1 {
                    let mut aside = sk.clone();
                    set_aside_across(&mut aside, &regions);
                    let cuts = (&aside.construction, &aside.construction_arcs, &aside.construction_circles) != (&sk.construction, &sk.construction_arcs, &sk.construction_circles);
                    if cuts && regions.iter().any(|r| open_ended(&sk, r)) {
                        // the record names only part of what bounds its regions: nothing is left out
                        // (the sketch keeps any line the record completed it with)
                        feats[k].regions_unread = "the curves its record names close no region".into();
                        feats[own].sketch = Some(sk);
                        continue;
                    }
                    sk = aside;
                }
                feats[own].sketch = Some(sk);
                feats[k].regions = Some(regions);
            }
            // (an empty reason: the outlines are all the sketch has, no choice)
            Err(why) => feats[k].regions_unread = why,
        }
    }
}

/// Leaves out a region that is a whole circle where a line another region names runs across it: the
/// line would cut the circle up, so it is no region of the sketch (a record left from before the
/// sketch changed).
fn drop_crossed_circles(sk: &Sketch, regions: &mut Vec<Region>) {
    let crossed = |region: &Region, others: &[Region]| {
        let [(id, _)] = region.as_slice() else { return false };
        let Some(edge_regions::Curve::Circle(m, r)) = edge_regions::drawn(sk, id) else { return false };
        others.iter().flatten().any(|(c, _)| match edge_regions::drawn(sk, c) {
            Some(edge_regions::Curve::Line(a, b)) => {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let t = (((m.0 - a.0) * dx + (m.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                dist(m, (a.0 + t * dx, a.1 + t * dy)) < r - 1e-6 && dist(m, a).max(dist(m, b)) > r + 1e-6
            }
            _ => false,
        })
    };
    let all = regions.clone();
    regions.retain(|x| !crossed(x, &all));
}

/// A circle and one line bound nothing outside the circle: the two pieces it is cut into are inside
/// it, whichever way round the record has the circle running. Where both pieces are picked they are
/// the whole circle, which is picked instead (else its face would be in two halves). Not where the
/// line runs from another circle's centre: it is a centre line, and the record names only a part.
fn join_cut_circles(sk: &Sketch, regions: &mut Vec<Region>) {
    let halved = |r: &Region| -> Option<(String, String, &'static str)> {
        let of = |kind: char| {
            let mut found = r.iter().filter(|(c, _)| c.starts_with(kind));
            let one = found.next()?;
            found.all(|x| x.0 == one.0).then_some(one)
        };
        let (circle, line) = (of('c')?, of('l')?);
        r.iter().all(|(c, _)| *c == circle.0 || *c == line.0).then_some((circle.0.clone(), line.0.clone(), line.1?))
    };
    for region in regions.iter_mut() {
        if halved(region).is_some() {
            region.iter_mut().filter(|(c, s)| c.starts_with('c') && *s == Some("outside")).for_each(|x| x.1 = Some("inside"));
        }
    }
    let all: Vec<_> = regions.iter().map(halved).collect();
    let centre_line = |id: &str| matches!(edge_regions::drawn(sk, id), Some(edge_regions::Curve::Line(a, b))
        if sk.circles.iter().filter_map(|c| sk.points.get(&c.0)).any(|m| dist(*m, a) < 1e-7 || dist(*m, b) < 1e-7));
    let both = |x: &(String, String, &str)| !centre_line(&x.1) && all.iter().flatten().any(|y| (&y.0, &y.1) == (&x.0, &x.1) && y.2 != x.2);
    let mut whole: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for (region, half) in std::mem::take(regions).into_iter().zip(&all) {
        match half.as_ref().filter(|x| both(x)) {
            Some(x) => if whole.insert(x.0.clone()) { out.push(vec![(x.0.clone(), Some("inside"))]) },
            None => out.push(region),
        }
    }
    *regions = out;
}

/// Whether a curve of the region stops short: one of its ends is on no other curve of the region,
/// and it meets no two of them. Such a record names only part of what bounds its region, so it says
/// nothing of the curves it leaves out. (A region with a curve not drawn here isn't judged.)
fn open_ended(sk: &Sketch, region: &Region) -> bool {
    let ids: BTreeSet<&str> = region.iter().map(|(c, _)| c.as_str()).collect();
    let Some(curves) = ids.iter().map(|id| edge_regions::drawn(sk, id)).collect::<Option<Vec<_>>>() else { return false };
    curves.iter().enumerate().any(|(n, curve)| {
        let (edge_regions::Curve::Line(a, b) | edge_regions::Curve::Arc(a, b, _)) = *curve else { return false };
        let others = || curves.iter().enumerate().filter(move |(m, _)| *m != n).map(|(_, c)| *c);
        let loose = [a, b].into_iter().any(|p| !others().any(|c| edge_regions::meet(edge_regions::Curve::Line(p, p), c)));
        loose && others().filter(|c| edge_regions::meet(*curve, *c)).count() < 2
    })
}

/// Makes construction of each line that lies along a longer one and shares an end with nothing (what
/// an offset or a dimension was drawn from): it bounds no region the longer line doesn't.
fn set_aside_along(sk: &mut Sketch, named: &BTreeSet<String>) {
    let drawn = |n: &usize| !sk.construction.contains(n);
    let mut uses: BTreeMap<u32, usize> = BTreeMap::new();
    for (a, b) in sk.lines.iter().enumerate().filter(|(n, _)| drawn(n)).map(|(_, l)| (l.0, l.1)).chain(sk.arcs.iter().map(|x| (x.0, x.1))) {
        *uses.entry(a).or_default() += 1;
        *uses.entry(b).or_default() += 1;
    }
    let ends = |l: &(u32, u32)| Some((*sk.points.get(&l.0)?, *sk.points.get(&l.1)?));
    let along: Vec<usize> = sk.lines.iter().enumerate().filter(|(n, l)| {
        if !drawn(n) || named.contains(&format!("l{}", n + 1)) || uses[&l.0] > 1 || uses[&l.1] > 1 { return false }
        let Some((a, b)) = ends(l) else { return false };
        sk.lines.iter().enumerate().filter(|(m, _)| m != n && drawn(m)).filter_map(|(_, x)| ends(x)).any(|(c, d)| {
            let on = |p| edge_regions::meet(edge_regions::Curve::Line(p, p), edge_regions::Curve::Line(c, d));
            dist(c, d) > dist(a, b) + 1e-9 && on(a) && on(b)
        })
    }).map(|(n, _)| n).collect();
    sk.construction.extend(along);
}

/// Makes construction of each curve no region names that meets one a region does: the record names
/// all that bounds its regions, so a curve drawn across or up to one (the chain an offset was made
/// from, say) is none of the profile. One clear of them may be a hole in a region, and stays.
fn set_aside_across(sk: &mut Sketch, regions: &[Region]) {
    let named: BTreeSet<&str> = regions.iter().flatten().map(|(c, _)| c.as_str()).collect();
    let bounds: Vec<_> = named.iter().filter_map(|id| edge_regions::drawn(sk, id)).collect();
    let across = |kind: char, n: usize| (0..n).filter(|i| {
        let id = format!("{kind}{}", i + 1);
        !named.contains(id.as_str()) && edge_regions::drawn(sk, &id).is_some_and(|c| bounds.iter().any(|b| edge_regions::meet(c, *b)))
    }).collect::<Vec<_>>();
    let (lines, arcs, circles) = (across('l', sk.lines.len()), across('a', sk.arcs.len()), across('c', sk.circles.len()));
    sk.construction.extend(lines);
    sk.construction_arcs.extend(arcs);
    sk.construction_circles.extend(circles);
}

/// An area in square metres that the regions' own can't be larger than.
pub fn area(sk: &Sketch, regions: &[Region]) -> f64 {
    regions.iter().map(|r| extent(sk, r)).map(|x| (x[2] - x[0]) * (x[3] - x[1])).sum()
}

/// The regions as a SolidCraft profile: by their curves where each is a whole closed loop of the
/// sketch, else with the side of each curve too, which tells apart the regions the same curves bound.
/// `by_curves` leaves the sides out: a region where one curve ends partway along another can be one
/// SolidCraft knows by its curves only.
pub fn profiles(sk: &Sketch, regions: &[Region], by_curves: bool) -> Value {
    let loops: Vec<Vec<&str>> = regions.iter().map(|r| {
        let mut out: Vec<&str> = Vec::new();
        for (c, _) in r {
            if !out.contains(&c.as_str()) {
                out.push(c);
            }
        }
        out
    }).collect();
    let whole: Vec<BTreeSet<String>> = design::loops(sk).into_iter().map(|(ids, _)| ids.into_iter().collect()).collect();
    let closed = loops.iter().all(|l| whole.contains(&l.iter().map(|c| c.to_string()).collect()));
    if by_curves || closed || regions.iter().flatten().any(|(_, side)| side.is_none()) {
        return json!({"type": "curves", "loops": loops});
    }
    let sided: Vec<Vec<Value>> = loops.iter().zip(regions).map(|(l, r)| l.iter().map(|c| {
        let mut sides: Vec<&str> = r.iter().filter(|x| x.0 == *c).filter_map(|x| x.1).collect();
        sides.dedup();
        let one = sides.iter().all(|s| *s == sides[0]);
        json!({"curve": c, "side": if one { sides[0] } else { "both" }})
    }).collect()).collect();
    json!({"type": "sided_curves", "loops": sided})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_cells_use_recorded_bounds_and_straight_supports() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (1.0, -1.0)), (3, (1.0, 1.0)), (4, (-1.0, 1.0)), (5, (-1.0, -1.0))]);
        sk.lines = vec![(2, 3), (4, 3), (2, 5), (4, 5)];
        sk.circles = vec![(1, 1.0)];
        sk.planes.push((([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0, 0.0, 2.0]), "test".into()));
        let r = |pairs: &[(&str, Option<&'static str>)]| pairs.iter().map(|(c, s)| (c.to_string(), *s)).collect::<Region>();
        let regions = vec![r(&[("c1", Some("inside"))]), r(&[("c1", Some("outside")), ("l1", Some("left")), ("?9", None)]),
            r(&[("c1", Some("outside")), ("l3", Some("right")), ("?10", None)]),
            r(&[("c1", Some("outside")), ("l4", Some("left")), ("l2", Some("right"))])];
        let q = 2.0_f64.sqrt();
        let mut bounds = [[0.0, 0.0, 2.0, 2.0*q], [0.5, 0.5, 2.0, q], [0.5, -0.5, 2.0, q], [-0.5, 0.5, 2.0, q]];
        let expected = vec![r(&[("c1", Some("inside"))]), r(&[("c1", Some("outside")), ("l1", Some("left")), ("l2", Some("right"))]),
            r(&[("c1", Some("outside")), ("l1", Some("left")), ("l3", Some("right"))]),
            r(&[("c1", Some("outside")), ("l4", Some("left")), ("l2", Some("right"))])];
        assert_eq!(round_corner_regions(&sk, &regions, &bounds), Some(expected));
        bounds[2][0] = 0.4;
        assert!(round_corner_regions(&sk, &regions, &bounds).is_none());
        bounds[2][0] = 0.5;
        sk.construction.insert(1);
        assert!(round_corner_regions(&sk, &regions, &bounds).is_none());
    }

    #[test]
    fn a_curve_no_region_names_is_set_aside_where_it_meets_one() {
        let mut sk = Sketch::default();
        for (n, p) in [(0.0, 0.0), (4.0, 0.0), (4.0, 2.0), (0.0, 2.0), (2.0, -1.0), (2.0, 3.0), (1.0, 1.0)].into_iter().enumerate() {
            sk.points.insert(n as u32 + 1, (p.0 * 1e-3, p.1 * 1e-3));
        }
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1), (5, 6)];
        sk.circles = vec![(7, 0.5e-3), (3, 0.5e-3)];
        let region: Region = ["l1", "l2", "l3", "l4"].iter().map(|c| (c.to_string(), None)).collect();
        set_aside_across(&mut sk, &[region]);
        // the line across and the circle on a corner go; the circle inside is a hole
        assert_eq!(sk.construction.clone().into_iter().collect::<Vec<_>>(), [4]);
        assert_eq!(sk.construction_circles.clone().into_iter().collect::<Vec<_>>(), [1]);
        // a circle picked whole that one of those lines runs across is no region
        let one = |c: &str| vec![(c.to_string(), None)];
        let mut picked: Vec<Region> = vec![["l1", "l2"].iter().map(|c| (c.to_string(), None)).collect(), one("c1"), one("c2")];
        sk.circles.push((1, 0.5e-3));
        picked.push(one("c3"));
        drop_crossed_circles(&sk, &mut picked);
        assert_eq!((picked.len(), picked.contains(&one("c1"))), (2, true));
        assert!(!picked.contains(&one("c2")) && !picked.contains(&one("c3")));
    }

    #[test]
    fn a_circle_cut_by_one_line_has_its_pieces_inside() {
        let item = |c: &str, s: &'static str| (c.to_string(), Some(s));
        let mut sk = Sketch::default();
        for (n, p) in [(0.0, 0.0), (4.0, 0.0), (2.0, 0.0)].into_iter().enumerate() {
            sk.points.insert(n as u32 + 1, (p.0 * 1e-3, p.1 * 1e-3));
        }
        sk.lines = vec![(1, 2)];
        sk.circles = vec![(3, 1e-3)];
        let ring = vec![item("c2", "outside"), item("c3", "inside")];
        let mut regions = vec![vec![item("c1", "outside"), item("l1", "left")], ring.clone()];
        join_cut_circles(&sk, &mut regions);
        assert_eq!(regions, [vec![item("c1", "inside"), item("l1", "left")], ring.clone()]);
        // both pieces picked: the whole circle
        regions.push(vec![item("c1", "outside"), item("l1", "right")]);
        let mut centred = regions.clone();
        join_cut_circles(&sk, &mut regions);
        assert_eq!(regions, [vec![item("c1", "inside")], ring]);
        // not where the line runs from another circle's centre
        sk.circles.push((1, 0.2e-3));
        join_cut_circles(&sk, &mut centred);
        assert_eq!(centred.len(), 3);
    }

    #[test]
    fn a_record_that_closes_no_region_is_told_from_one_that_does() {
        let mut sk = Sketch::default();
        for (n, p) in [(0.0, 0.0), (4.0, 0.0), (4.0, 2.0), (0.0, 2.0), (1.0, 1.0), (2.0, 1.0), (2.0, 1.5)].into_iter().enumerate() {
            sk.points.insert(n as u32 + 1, (p.0 * 1e-3, p.1 * 1e-3));
        }
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1), (5, 6), (6, 7)];
        let region = |ids: &[&str]| -> Region { ids.iter().map(|c| (c.to_string(), None)).collect() };
        assert!(!open_ended(&sk, &region(&["l1", "l2", "l3", "l4"])));
        // two sides of a hole whose other two the record leaves out
        assert!(open_ended(&sk, &region(&["l1", "l2", "l3", "l4", "l5", "l6"])));
    }

    #[test]
    fn a_loose_line_along_a_longer_one_is_set_aside() {
        let mut sk = Sketch::default();
        for (n, p) in [(0.0, 0.0), (4.0, 0.0), (4.0, 2.0), (1.0, 0.0), (2.0, 0.0), (1.0, 1.0), (2.0, 1.0)].into_iter().enumerate() {
            sk.points.insert(n as u32 + 1, (p.0 * 1e-3, p.1 * 1e-3));
        }
        // a corner, a stretch along its first side, and a line clear of both
        sk.lines = vec![(1, 2), (2, 3), (4, 5), (6, 7)];
        set_aside_along(&mut sk, &BTreeSet::new());
        assert_eq!(sk.construction.into_iter().collect::<Vec<_>>(), [2]);
    }

    // the side the region is on
    const LEFT: &str = "moSegmRightTrimEdgeIdRep_c";
    const RIGHT: &str = "moSegmLeftTrimEdgeIdRep_c";
    const SKETCH: u32 = 7;

    #[test]
    fn indexed_circle_edges_require_a_complete_ordered_circle() {
        let circle = |bad: bool| {
            let mut r = Record::default();
            r.b.extend(4u16.to_le_bytes());
            for index in 0..4u32 {
                r.cls("moEdgeRef_c");
                for n in [4, if bad && index == 1 { 2 } else { index }, 5] { r.b.extend(n.to_le_bytes()); }
                r.b.extend([3, 0, 0, 0]);
                r.b.extend([0; 4]);
                r.b.extend([0x11; 16]);
                r.cls("moVertexRef_c");
                r.b.extend([0x22; 60]);
                r.reference("moFaceRep_c", 0);
                for _ in 0..3 { r.reference(LEFT, 15); }
            }
            r
        };
        let mut r = circle(false);
        let p = r.b.len();
        r.b.extend([0, 0, 0, 0, 1, 0]);
        r.cls("moRegionBound_c");
        r.b.extend(1u32.to_le_bytes());
        for x in [1.0_f64, 2.0, 3.0, 4.0] { r.b.extend(x.to_le_bytes()); }
        let ids = BTreeSet::from([SKETCH]);
        let got = contour(&r.b, 0, &ids, None).unwrap();
        assert!(got.0.iter().all(|e| (e.0, e.1, e.2) == (Some(15), Some(15), 15)));
        assert_eq!(region_bound(&r.b, p).unwrap().1, [1.0, 2.0, 3.0, 4.0]);
        assert!(contour(&circle(true).b, 0, &ids, None).is_none());
    }

    fn head(number: u32, own: u32, styled: bool) -> Vec<u8> {
        let mut b = [number.to_le_bytes(), own.to_le_bytes()].concat();
        b.extend([0xff, 0xff, 1, 0, 1]);
        b.extend(if styled { [0xff, 0xff, 0xff, 0xff, 5, 0, 0xff, 0xff] } else { [0xff; 8] });
        b.extend([0, 0, 0x80, 0xbf]);
        b.extend([0; 16]);
        b.extend([0x80, 0xbf, 0, 0, 0xf0, 0x3f]);
        b
    }

    fn point(own: u32, (x, y): (f64, f64)) -> Vec<u8> {
        let mut b = head(0, own, false);
        b.extend([0x1e, 0]);
        b.extend(x.to_le_bytes());
        b.extend(y.to_le_bytes());
        b.extend([0; 12]);
        b
    }

    fn drawn(number: u32, a: u16, c: u16, centre: Option<u16>, sense: i32, styled: bool, flag: u16) -> Vec<u8> {
        let mut b = head(number, 100 + number, styled);
        for v in [a, c, flag] {
            b.extend(v.to_le_bytes());
        }
        b.extend([0; 10]);
        b.extend(sense.to_le_bytes());
        for v in centre.map_or([0u16; 6], |m| [m, 0xFFFE, 0, 0, 0, 0]) {
            b.extend(v.to_le_bytes());
        }
        b.extend([0; 8]);
        b
    }

    type Pick = (u32, u32, u32, &'static str);

    /// Writes a region choice: each class is declared once, then given by its number.
    #[derive(Default)]
    struct Record {
        seen: Vec<String>,
        b: Vec<u8>,
    }

    impl Record {
        fn cls(&mut self, name: &str) {
            if let Some(n) = self.seen.iter().position(|x| x == name) {
                self.b.extend((0x8001 + n as u16).to_le_bytes());
                return;
            }
            self.seen.push(name.into());
            self.b.extend([0xff, 0xff, 1, 0, name.len() as u8, 0]);
            self.b.extend(name.as_bytes());
        }

        fn reference(&mut self, name: &str, number: u32) {
            self.cls(name);
            self.b.extend([0, 0]);
            self.cls("moFR_c");
            self.b.extend([0, 0]);
            self.b.extend(SKETCH.to_le_bytes());
            self.b.extend(0x5A00_0001u32.to_le_bytes());
            if number == 0 {
                self.b.extend([0; 6]);
            } else {
                self.b.extend(number.to_le_bytes());
                self.b.extend([0; 4]);
            }
        }

        /// `listed`: a region the sketch lists before the choice. `vertex`: each edge carries one.
        fn choice(picked: &[Vec<Pick>], listed: &[Vec<Pick>], vertex: bool) -> Vec<u8> {
            let mut r = Record::default();
            if !listed.is_empty() {
                r.b.extend(100_001u32.to_le_bytes());
                r.regions(listed, false);
            }
            r.cls("moContourChooser_c");
            r.b.extend((picked.len() as u16).to_le_bytes());
            r.regions(picked, vertex);
            r.b
        }

        fn regions(&mut self, picked: &[Vec<Pick>], vertex: bool) {
            let r = self;
            for edges in picked {
                r.cls("moOneContour_c");
                r.b.extend((edges.len() as u16).to_le_bytes());
                for &(before, after, own, side) in edges {
                    r.cls("moEdgeRef_c");
                    r.b.extend([1, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0]);
                    r.b.extend([0x11; 16]);
                    if vertex {
                        r.cls("moVertexRef_c");
                        r.b.extend([0xff; 8]);
                        r.b.extend([0x22; 30]);
                        r.b.extend([2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                    } else if (before, after, own) == (0, 0, 0) {
                        // (a model edge can have a vertex that does not end as the others do)
                        r.cls("moVertexRef_c");
                        r.b.extend([0xff; 8]);
                        r.b.extend([0x22; 30]);
                    } else {
                        r.b.extend([0, 0]);
                    }
                    r.reference("moFaceRep_c", 0);
                    for n in [before, after, own] {
                        r.reference(side, n);
                    }
                }
            }
        }
    }

    /// The features read from a sketch with these records and a boss that picks regions of it.
    fn part(points: &[(f64, f64)], curves: &[Vec<u8>], picked: &[Vec<Pick>], draw: impl Fn(&mut Sketch), cut: usize) -> (Sketch, Feature) {
        let record = Record::choice(picked, &[], false);
        with(points, curves, &record[..record.len() - cut], draw)
    }

    fn with(points: &[(f64, f64)], curves: &[Vec<u8>], record: &[u8], draw: impl Fn(&mut Sketch)) -> (Sketch, Feature) {
        let mut b = vec![0u8; 16];
        for (n, p) in points.iter().enumerate() {
            b.extend(point(n as u32 + 1, *p));
        }
        b.extend(curves.concat());
        let mut sk = Sketch::new("Sketch1", 16);
        sk.end = b.len();
        sk.points = points.iter().enumerate().map(|(n, p)| (n as u32 + 1, *p)).collect();
        draw(&mut sk);
        let mut f = Feature::new("sketch", "Sketch1", 16, "");
        (f.fid, f.sketch) = (SKETCH, Some(sk));
        b.extend([0; 8]);
        b.extend(record);
        b.extend([0; 40]);
        let mut boss = Feature::new("boss", "Boss1", b.len(), "");
        boss.profile = Some("Sketch1".into());
        b.extend([0; 16]);
        let mut feats = vec![f, boss];
        read(&b, &mut feats);
        (feats[0].sketch.clone().unwrap(), feats.pop().unwrap())
    }

    const CROSSED: [(f64, f64); 4] = [(0.0, 0.0), (0.01, 0.0), (0.012, 0.0), (0.022, 0.0)];

    fn crossed(sense: i32) -> Vec<Vec<u8>> {
        vec![drawn(1, 1, 1, Some(0), sense, false, 1), drawn(2, 3, 3, Some(2), sense, false, 1)]
    }

    fn two(sk: &mut Sketch) {
        sk.circles = vec![(1, 0.01), (3, 0.01)];
    }

    fn region(items: &[(&str, &'static str)]) -> Option<Vec<Region>> {
        Some(vec![items.iter().map(|(c, s)| (c.to_string(), Some(*s))).collect()])
    }

    #[test]
    fn the_part_of_one_circle_outside_the_other() {
        let (sk, boss) = part(&CROSSED, &crossed(1), &[vec![(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]], two, 0);
        assert_eq!(boss.regions, region(&[("c1", "inside"), ("c2", "outside")]));
        assert_eq!(profiles(&sk, boss.regions.as_ref().unwrap(), false), json!({"type": "sided_curves", "loops": [
            [{"curve": "c1", "side": "inside"}, {"curve": "c2", "side": "outside"}]]}));
        assert_eq!(profiles(&sk, boss.regions.as_ref().unwrap(), true), json!({"type": "curves", "loops": [["c1", "c2"]]}));
    }

    #[test]
    fn a_curve_no_record_draws_is_an_edge_of_the_body() {
        let (_, boss) = part(&CROSSED, &crossed(1), &[vec![(9, 9, 1, LEFT), (1, 1, 9, RIGHT)]], two, 0);
        assert!(boss.regions.is_none() && !boss.regions_unread.is_empty());
        assert_eq!(boss.edge_regions.unwrap().1, vec![vec![("c1".to_string(), Some("inside")), ("?9".to_string(), None)]]);
    }

    #[test]
    fn model_edges_between_two_pieces_of_a_curve_are_passed_over() {
        // (a number of 0 is an edge of the model; one with no numbers at all has its own vertex)
        let mut edges = vec![(2, 0, 1, LEFT), (0, 0, 0, LEFT), (0, 2, 1, LEFT), (1, 1, 2, RIGHT)];
        for _ in 0..4 {
            let (_, boss) = part(&CROSSED, &crossed(1), &[edges.clone()], two, 0);
            let mut got = boss.regions.unwrap().remove(0);
            got.sort();
            assert_eq!(got, region(&[("c1", "inside"), ("c2", "outside")]).unwrap()[0]);
            edges.rotate_left(1);
        }
    }

    #[test]
    fn a_model_edge_between_two_curves_is_not_read() {
        let (_, boss) = part(&CROSSED, &crossed(1), &[vec![(2, 0, 1, LEFT), (0, 0, 0, LEFT), (0, 1, 2, RIGHT)]], two, 0);
        assert!(boss.regions.is_none());
        assert_eq!(boss.regions_unread, "region 1 of its record does not read");
    }

    #[test]
    fn a_clockwise_circle_has_its_inside_on_the_right() {
        let (_, boss) = part(&CROSSED, &crossed(-1), &[vec![(2, 2, 1, RIGHT), (1, 1, 2, LEFT)]], two, 0);
        assert_eq!(boss.regions, region(&[("c1", "inside"), ("c2", "outside")]));
    }

    #[test]
    fn a_whole_loop_goes_by_its_curves() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.05, 0.0), (0.06, 0.0)];
        let (sk, boss) = part(&points, &crossed(1), &[vec![(2, 2, 2, LEFT)]], two, 0);
        assert_eq!(profiles(&sk, boss.regions.as_ref().unwrap(), false), json!({"type": "curves", "loops": [["c2"]]}));
    }

    #[test]
    fn a_curve_only_the_record_has_is_added() {
        // half a disc: its arc is drawn clockwise in a line style of its own, and read as construction
        let points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0)];
        let curves = [drawn(1, 1, 2, None, 1, false, 1), drawn(2, 1, 2, Some(0), -1, true, 0)];
        let (sk, boss) = part(&points, &curves, &[vec![(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]], |sk| sk.lines = vec![(2, 3)], 0);
        assert_eq!(sk.arcs, vec![(2, 3, 1)]);
        assert_eq!(design::arc_ends_at(&sk, 0), (3, 2));
        assert_eq!(design::arc_ends(&sk, 2, 3, 1), (3, 2));
        assert!(design::short_arcs(&sk).is_empty());
        assert_eq!(boss.regions, region(&[("l1", "left"), ("a1", "inside")]));
    }

    #[test]
    fn a_line_its_records_call_construction_is_construction() {
        // a square with its diagonals: one is construction, the other is drawn over a real line
        let points = [(0.0, 0.0), (0.01, 0.0), (0.01, 0.01), (0.0, 0.01)];
        let line = |number, a, c, flag| drawn(number, a, c, None, 1, false, flag);
        let curves = [line(1, 0, 1, 1), line(2, 1, 2, 1), line(3, 2, 3, 1), line(4, 3, 0, 1), line(0, 2, 0, 0), line(0, 1, 3, 0), line(5, 3, 1, 1)];
        let (sk, _) = part(&points, &curves, &[], |sk| sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1), (1, 3), (2, 4)], 0);
        assert_eq!(sk.construction, BTreeSet::from([4]));
    }

    #[test]
    fn a_circle_only_an_arcs_record_has_is_that_arc() {
        // two circles: one is a hole, the other was taken for a circle through a wrong point
        let points = [(-0.004, 0.0), (0.004, 0.0), (0.0, 0.003), (0.05, 0.0), (0.052, 0.0)];
        let curves = [drawn(1, 0, 1, None, 1, false, 1), drawn(2, 0, 1, Some(2), 1, false, 1), drawn(3, 4, 4, Some(3), 1, false, 1)];
        let read = |radius: f64| part(&points, &curves, &[], |sk| {
            sk.lines = vec![(1, 2)];
            sk.circles = vec![(3, radius), (4, radius)];
            sk.curve_of = [(("arc".to_string(), 7), "c1".to_string()), (("arc".to_string(), 8), "c2".to_string())].into_iter().collect();
        }, 0).0;
        let sk = read(0.002);
        assert_eq!((sk.arcs.clone(), sk.circles.clone()), (vec![(1, 2, 3)], vec![(4, 0.002)]));
        assert_eq!(sk.curve_of.values().collect::<Vec<_>>(), ["a1", "c1"]);
        assert_eq!(sk.numbered, BTreeMap::from([(1, "l1".into()), (2, "a1".into()), (3, "c1".into())]));
    }

    #[test]
    fn an_arc_between_two_centres_takes_the_one_its_record_has() {
        // a chord with an arc; the handles left its centre open between (0, 3) and (0, -8)
        let points = [(-0.004, 0.0), (0.004, 0.0), (0.0, 0.003)];
        let curves = [drawn(1, 0, 1, None, 1, false, 1), drawn(2, 0, 1, Some(2), 1, false, 1)];
        let (sk, _) = part(&points, &curves, &[], |sk| {
            sk.lines = vec![(1, 2)];
            sk.points.insert(9, (0.0, -0.008));
            sk.arcs = vec![(1, 2, 9)];
            sk.alt_centres.insert(0, (0.0, 0.008));
        }, 0);
        assert_eq!((sk.arcs.clone(), sk.alt_centres.len()), (vec![(1, 2, 3)], 0));
        assert_eq!(sk.numbered, BTreeMap::from([(1, "l1".into()), (2, "a1".into())]));
    }

    #[test]
    fn a_profile_has_its_curves_by_their_records_numbers() {
        // a square and a circle; number 3 is on two records, and 5 is a line the handles did not give
        let points = [(0.0, 0.0), (0.01, 0.0), (0.01, 0.01), (0.0, 0.01), (0.05, 0.0), (0.055, 0.0)];
        let line = |number, a, c| drawn(number, a, c, None, 1, false, 1);
        let curves = [line(17, 1, 2), line(4, 0, 1), line(3, 2, 3), line(3, 3, 0), line(5, 0, 2), drawn(9, 5, 5, Some(4), 1, false, 1), line(11, 1, 0)];
        let (sk, _) = part(&points, &curves, &[], |sk| {
            sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1)];
            sk.circles = vec![(5, 0.005)];
        }, 0);
        assert_eq!(sk.numbered, BTreeMap::from([(17, "l2".into()), (4, "l1".into()), (9, "c1".into()), (11, "l1".into())]));
        assert_eq!(sk.lines.len(), 4);
    }

    #[test]
    fn a_sweep_runs_along_the_chain_of_its_path_sketch() {
        // an L whose sketch also holds a line from the origin; the chain names two of the three
        let mut b = vec![0u8; 16];
        for (n, p) in [(0.0, 0.0), (0.0, 0.02), (0.01, 0.0), (0.01, 0.01), (0.03, 0.01)].into_iter().enumerate() {
            b.extend(point(n as u32 + 1, p));
        }
        for (number, a, c) in [(1, 0, 1), (4, 2, 3), (6, 3, 4)] {
            b.extend(drawn(number, a, c, None, 1, false, 1));
        }
        let mut sk = Sketch::new("Sketch1", 16);
        sk.end = b.len();
        sk.points = [(1, (0.0, 0.0)), (2, (0.0, 0.02)), (3, (0.01, 0.0)), (4, (0.01, 0.01)), (5, (0.03, 0.01))].into_iter().collect();
        sk.lines = vec![(1, 2), (3, 4), (4, 5)];
        b.extend([0; 40]);
        for (chain, want) in [(vec![6, 4], vec!["l3", "l2"]), (vec![4, 1], vec![]), (vec![4, 5], vec![]), (vec![], vec![])] {
            let mut f = Feature::new("sketch", "Sketch1", 16, "");
            sk.chain = chain;
            (f.fid, f.sketch) = (SKETCH, Some(sk.clone()));
            let mut sweep = Feature::new("sweep", "Sweep1", b.len(), "");
            sweep.path = Some("Sketch1".into());
            let mut feats = [f, sweep];
            read(&b, &mut feats);
            assert_eq!(feats[0].sketch.as_ref().unwrap().chain_curves, want);
        }
    }

    #[test]
    fn an_edge_with_a_vertex() {
        let record = Record::choice(&[vec![(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]], &[], true);
        let (_, boss) = with(&CROSSED, &crossed(1), &record, two);
        assert_eq!(boss.regions, region(&[("c1", "inside"), ("c2", "outside")]));
    }

    #[test]
    fn the_sketchs_own_list_of_regions_is_no_choice() {
        let listed = [vec![(1, 1, 1, LEFT)]];
        let (_, boss) = with(&CROSSED, &crossed(1), &Record::choice(&[], &listed, false), two);
        assert!(boss.regions.is_none() && boss.regions_unread.is_empty());
        let (_, boss) = with(&CROSSED, &crossed(1), &Record::choice(&[vec![(2, 2, 2, LEFT)]], &listed, false), two);
        assert_eq!(boss.regions, region(&[("c2", "inside")]));
    }

    #[test]
    fn an_outline_and_its_hole_in_one_run() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.001, 0.0), (0.003, 0.0)];
        let edges = vec![(0, 0, 1, LEFT), (0, 1, 2, RIGHT), (0, 0, 2, RIGHT), (0, 2, 1, LEFT)];
        let (_, boss) = part(&points, &crossed(1), &[edges], |sk| sk.circles = vec![(1, 0.01), (3, 0.002)], 0);
        assert_eq!(boss.regions, region(&[("c1", "inside")]));
    }

    #[test]
    fn an_outline_in_pieces_and_its_hole_in_one_run() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.001, 0.0), (0.003, 0.0)];
        let edges = vec![(0, 0, 1, LEFT), (1, 1, 1, LEFT), (0, 1, 2, RIGHT), (0, 0, 2, RIGHT), (0, 2, 1, LEFT)];
        let (_, boss) = part(&points, &crossed(1), &[edges], |sk| sk.circles = vec![(1, 0.01), (3, 0.002)], 0);
        assert_eq!(boss.regions, region(&[("c1", "inside")]));
    }

    #[test]
    fn a_hole_under_an_arc() {
        // half a disc, with a hole above both ends of its arc
        let points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0), (0.0, 0.005), (0.002, 0.005)];
        let curves = [drawn(1, 2, 1, None, 1, false, 1), drawn(2, 1, 2, Some(0), 1, false, 1), drawn(3, 4, 4, Some(3), 1, false, 1)];
        let edges = vec![(2, 2, 1, LEFT), (1, 1, 2, LEFT), (3, 3, 3, RIGHT)];
        let (_, boss) = part(&points, &curves, &[edges], |sk| {
            (sk.lines, sk.arcs, sk.circles) = (vec![(3, 2)], vec![(2, 3, 1)], vec![(4, 0.002)]);
        }, 0);
        assert_eq!(boss.regions, region(&[("l1", "left"), ("a1", "inside")]));
    }

    #[test]
    fn the_two_halves_of_one_circle() {
        // two arcs with the same ends and centre: their records say which is which
        let points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0)];
        let curves = [drawn(1, 2, 1, None, 1, false, 1), drawn(2, 1, 2, Some(0), 1, false, 1), drawn(3, 2, 1, Some(0), 1, false, 1)];
        for (number, side, want) in [(2, LEFT, [("l1", "left"), ("a1", "inside")]), (3, RIGHT, [("l1", "right"), ("a2", "inside")])] {
            let edges = vec![(number, number, 1, side), (1, 1, number, LEFT)];
            let (sk, boss) = part(&points, &curves, &[edges], |sk| (sk.lines, sk.arcs) = (vec![(3, 2)], vec![(2, 3, 1); 2]), 0);
            assert_eq!(boss.regions, region(&want));
            assert_eq!((sk.arc_starts.get(&0), sk.arc_starts.get(&1)), (Some(&2), Some(&3)));
        }
    }

    #[test]
    fn a_circle_stored_twice_with_no_face_is_marked() {
        for (numbers, want) in [(&[0u32, 0][..], vec![1]), (&[0, 2], vec![]), (&[0], vec![])] {
            let mut curves = vec![drawn(1, 1, 1, Some(0), 1, false, 1)];
            curves.extend(numbers.iter().map(|&n| drawn(n, 3, 3, Some(2), 1, false, 1)));
            let (sk, _) = part(&CROSSED, &curves, &[], two, 0);
            assert_eq!(sk.twice_circles.into_iter().collect::<Vec<_>>(), want);
        }
    }

    #[test]
    fn a_number_on_two_records_is_an_edge_to_look_for() {
        let curves = [crossed(1), vec![drawn(2, 0, 2, None, 1, false, 1)]].concat();
        let (_, boss) = part(&CROSSED, &curves, &[vec![(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]], two, 0);
        assert_eq!(boss.edge_regions.unwrap().1, vec![vec![("c1".to_string(), Some("inside")), ("?2".to_string(), None)]]);
    }

    #[test]
    fn a_copy_of_a_sketch_has_its_own_choice_after_the_boss() {
        for record in [Record::choice(&[vec![(2, 2, 2, LEFT)]], &[], false), [Record::choice(&[], &[], false), outlines(&[&[2]])].concat()] {
            let mut b = vec![0u8; 16];
            for (n, p) in CROSSED.iter().enumerate() {
                b.extend(point(n as u32 + 1, *p));
            }
            b.extend(crossed(1).concat());
            let mut sk = Sketch::new("Sketch1", 16);
            sk.end = b.len();
            sk.points = CROSSED.iter().enumerate().map(|(n, p)| (n as u32 + 1, *p)).collect();
            sk.circles = vec![(1, 0.01), (3, 0.01)];
            let mut sketch = Feature::new("sketch", "Sketch1", 16, "");
            let mut again = Feature::new("sketch", "Sketch1<2>", sk.end + 4, "");
            let mut boss = Feature::new("boss", "Boss1", sk.end + 2, "");
            boss.profile = Some("Sketch1<2>".into());
            (sketch.fid, again.fid) = (SKETCH, SKETCH + 9);
            (sketch.sketch, again.sketch) = (Some(sk.clone()), Some(sk));
            b.extend([0; 8]);
            b.extend(record);
            b.extend([0; 56]);
            let mut feats = vec![sketch, again, boss];
            read(&b, &mut feats);
            assert_eq!(feats[2].regions, Some(vec![vec![("c2".to_string(), Some("inside"))]]));
        }
    }

    #[test]
    fn a_sketch_read_again_has_the_construction_of_the_first() {
        let mut first = Sketch::new("Sketch1", 0);
        first.points = [(1, (0.0, 0.0)), (2, (0.01, 0.0)), (3, (0.0, 0.01))].into_iter().collect();
        first.lines = vec![(1, 2), (2, 3), (3, 1)];
        let mut again = first.clone();
        (first.construction, again.construction) = (BTreeSet::from([1, 2]), BTreeSet::from([1]));
        assert_eq!(with_construction_of(&again, &first).unwrap().construction, BTreeSet::from([1, 2]));
        again.points.insert(3, (0.0, 0.02));
        assert!(with_construction_of(&again, &first).is_none());
    }

    fn outlines(picked: &[&[u32]]) -> Vec<u8> {
        let mut b = Vec::new();
        for (n, numbers) in picked.iter().enumerate() {
            b.extend([0x10, 0x90]);
            b.extend((numbers.len() as u16).to_le_bytes());
            b.extend(numbers.iter().flat_map(|x| x.to_le_bytes()));
            b.extend([1, 0]);
            b.extend((n as u32).to_le_bytes());
            b.extend([1, 0, 0, 0]);
            b.extend([0xff; 12]);
            b.extend([5, 0, 0, 0, 5, 0, 0, 0]);
        }
        b
    }

    #[test]
    fn outline_positions_can_be_written_out_of_order() {
        let b = outlines(&[&[12], &[27]]);
        let (first, second) = b.split_at(b.len() / 2);
        let reversed = [second, first].concat();
        assert_eq!(picked_outlines(&reversed, 0, reversed.len()), vec![vec![12], vec![27]]);
        // A missing first position does not turn a later outline into the first one.
        assert!(picked_outlines(second, 0, second.len()).is_empty());
    }

    #[test]
    fn outlines_picked_by_a_curve_go_with_the_regions() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.05, 0.0), (0.06, 0.0)];
        let record = [Record::choice(&[vec![(2, 2, 2, LEFT)]], &[], false), outlines(&[&[1], &[9]])].concat();
        let (_, boss) = with(&points, &crossed(1), &record, two);     // curve 9 is no longer in the sketch
        let one = |c: &str| vec![(c.to_string(), Some("inside"))];
        assert_eq!(boss.regions, Some(vec![one("c2"), one("c1")]));
        let (_, boss) = with(&points, &crossed(1), &outlines(&[&[1]]), two);
        assert_eq!(boss.regions, Some(vec![one("c1")]));
        let (_, boss) = with(&points, &crossed(1), &outlines(&[&[9]]), two);
        assert!(boss.regions.is_none() && !boss.regions_unread.is_empty());
        let (_, boss) = with(&points, &crossed(1), &outlines(&[&[1], &[2]]), two);      // all there is: no choice
        assert!(boss.regions.is_none() && boss.regions_unread.is_empty());
    }

    #[test]
    fn a_list_of_outlines_can_pick_the_whole_sketch() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.05, 0.0), (0.06, 0.0)];
        let declared = [&b"\xff\xff\x01\0\x09\0suObArray\x01\0\xff\xff\x01\0\x0f\0moSketchChain_c"[..], &b"\x10\x91\x01\0"[..]];
        for class in declared {
            let class = if class.len() > 4 { class.to_vec() } else { [class, &[0x12, 0x91]].concat() };
            for (kind, want) in [(1u8, region(&[("c1", "")])), (2, None)] {
                let mut list = outlines(&[&[1]]);
                list.splice(..2, [&[kind, 0], &class[..]].concat()); // (its class goes where the outline's was)
                let (_, boss) = with(&points, &crossed(1), &list, two);
                assert_eq!(boss.regions.map(|r| r.len()), want.map(|r| r.len()), "{kind}");
            }
            let mut list = outlines(&[&[1]]);
            list.splice(..2, [&[2, 0], &class[..]].concat());
            let picked = [Record::choice(&[vec![(2, 2, 2, LEFT)]], &[], false), list].concat();
            assert_eq!(with(&points, &crossed(1), &picked, two).1.regions, region(&[("c2", "inside")]));
        }
    }

    #[test]
    fn an_outline_picked_by_all_its_curves() {
        // two triangles; one is picked as a region, the other by its three curves
        let points = [(0.0, 0.0), (0.01, 0.0), (0.0, 0.01), (0.02, 0.0), (0.03, 0.0), (0.02, 0.01)];
        let curves: Vec<Vec<u8>> = [(1, 0, 1), (2, 1, 2), (3, 2, 0), (4, 3, 4), (5, 4, 5), (6, 5, 3)].iter()
            .map(|&(n, a, c)| drawn(n, a, c, None, 1, false, 1)).collect();
        let draw = |sk: &mut Sketch| sk.lines = vec![(1, 2), (2, 3), (3, 1), (4, 5), (5, 6), (6, 4)];
        let ring = |n: u32| vec![(n + 2, n + 1, n, LEFT), (n, n + 2, n + 1, LEFT), (n + 1, n, n + 2, LEFT)];
        let of = |regions: &Option<Vec<Region>>| regions.as_ref().map(|x| x.iter().map(|r| r.iter().map(|(c, _)| c.clone()).collect::<BTreeSet<_>>()).collect::<Vec<_>>());
        let set = |x: [&str; 3]| x.iter().map(|c| c.to_string()).collect::<BTreeSet<_>>();
        let (first, second) = (set(["l1", "l2", "l3"]), set(["l4", "l5", "l6"]));
        for (regions, picked, want) in [
            (vec![ring(1)], vec![5, 4, 6], Some(vec![first, second.clone()])),
            (vec![], vec![5, 4, 6], Some(vec![second])),
            (vec![ring(1)], vec![5, 4, 9], None),       // one of its curves is gone: not known what is left
        ] {
            let mut record = if regions.is_empty() { Vec::new() } else { Record::choice(&regions, &[], false) };
            record.extend(outlines(&[&picked]));
            let (_, boss) = with(&points, &curves, &record, draw);
            assert_eq!(of(&boss.regions), want);
            assert_eq!(boss.regions_unread.is_empty(), want.is_some());
        }
    }

    #[test]
    fn what_does_not_read_leaves_the_feature_as_it_was() {
        for (picked, cut) in [(vec![(9, 9, 9, LEFT)], 0), (vec![(1, 1, 1, LEFT)], 30), (vec![(2, 2, 1, LEFT)], 0)] {
            let (sk, boss) = part(&CROSSED, &crossed(1), &[picked], two, cut);
            assert!(boss.regions.is_none() && !boss.regions_unread.is_empty());
            assert!(sk.circles == vec![(1, 0.01), (3, 0.01)] && sk.problems.is_empty());
        }
        let (_, boss) = part(&CROSSED, &crossed(1), &[], two, 0);
        assert!(boss.regions.is_none() && boss.regions_unread.is_empty());
    }
}
