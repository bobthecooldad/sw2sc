//! Sketch blocks: a profile drawn as its own curves with copies of a block placed on it. The
//! feature stream holds the block's curves once (its definition), where each copy was put and how
//! far it was turned, and after the last copy the profile's own curves. The region is what the
//! profile's and the copies' curves bound, an edge two of them share bounding nothing.

use super::sketch::{entities, read_sketch, Ent, Tags};
use super::Sketch;

const INSTANCE: &str = "moSketchBlockInst_c";
const DEFINITION: &str = "moSketchBlockDef_c";
/// Points closer than this are one (metres).
const SAME: f64 = 1e-6;
/// A copy's stored place is approximate: it snaps to a point of the profile within this.
const SNAP: f64 = 1.5e-3;

type P = (f64, f64);

struct Placement {
    at: usize,
    xy: P,
    angle: f64,
}

#[derive(Default)]
struct Curves {
    lines: Vec<(P, P)>,
    arcs: Vec<(P, P, P)>,
    circles: Vec<(P, f64)>,
}

fn f64_at(b: &[u8], o: usize) -> f64 {
    b.get(o..o + 8).map_or(f64::NAN, |x| f64::from_le_bytes(x.try_into().unwrap()))
}

/// Each copy's place: x, y, 87 zero bytes, the angle in radians and 1.0.
fn placements(b: &[u8], s: usize, e: usize) -> Vec<Placement> {
    (s + 111..e.min(b.len()).saturating_sub(7))
        .filter(|&j| f64_at(b, j) == 1.0 && b[j - 95..j - 8].iter().all(|&x| x == 0))
        .filter_map(|j| {
            let (x, y, angle) = (f64_at(b, j - 111), f64_at(b, j - 103), f64_at(b, j - 8));
            (x.abs() < 10.0 && y.abs() < 10.0 && angle.abs() < 7.0).then_some(Placement { at: j - 111, xy: (x, y), angle })
        })
        .collect()
}

/// The block's base point: the two numbers after a 1.0 and a two-byte tag, before `14 00 00 00`.
fn base_point(b: &[u8], s: usize, e: usize) -> Option<P> {
    let at = (s + 28..e.min(b.len()).saturating_sub(3))
        .find(|&i| {
            // (older records have 8 zero bytes between the 1.0 and the tag)
            b[i..i + 4] == [0x14, 0, 0, 0] && b[i - 17] == 0
                && (b[i - 20..i - 18] == [0xf0, 0x3f] || i >= 28 && b[i - 28..i - 26] == [0xf0, 0x3f] && b[i - 26..i - 18] == [0; 8])
        })?;
    let xy = (f64_at(b, at - 16), f64_at(b, at - 8));
    (xy.0.abs() < 10.0 && xy.1.abs() < 10.0).then_some(xy)
}

/// The profile's own drawn curves, and every point of its list.
fn own_curves(b: &[u8], s: usize, e: usize) -> (Curves, Vec<P>) {
    let ents = entities(b, s, e);
    let points: Vec<Option<P>> = ents.iter().filter_map(|x| match x {
        Ent::P(_, x, y, located) => Some(located.then_some((*x, *y))),
        _ => None,
    }).collect();
    let at = |k: u16| points.get(k as usize).copied().flatten();
    let mut c = Curves::default();
    for x in &ents {
        let Ent::S(_, a, z, 1, tail) = x else { continue };
        let (Some(p), Some(q)) = (at(*a), at(*z)) else { continue };
        if tail[1] != 0xFFFE {
            c.lines.push((p, q));
        } else if let Some(m) = at(tail[0]) {
            if a == z {
                c.circles.push((m, dist(m, p)));
            } else {
                c.arcs.push((p, q, m));
            }
        }
    }
    (c, points.into_iter().flatten().collect())
}

fn dist(a: P, b: P) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// The length of `line` that lies along any of `others`.
fn shared((p, q): (P, P), others: &[(P, P)]) -> f64 {
    let len = dist(p, q);
    if len < SAME {
        return 0.0;
    }
    let off = |a: P| ((q.0 - p.0) * (a.1 - p.1) - (q.1 - p.1) * (a.0 - p.0)).abs() / len;
    let along = |a: P| ((a.0 - p.0) * (q.0 - p.0) + (a.1 - p.1) * (q.1 - p.1)) / len;
    others.iter().filter(|o| off(o.0) < SAME && off(o.1) < SAME)
        .map(|o| (along(o.0).max(along(o.1)).min(len) - along(o.0).min(along(o.1)).max(0.0)).max(0.0))
        .sum()
}

/// Where a copy stored at `xy` is: of the profile's points near it, the one that lays most of the
/// copy's edges along the profile's, else the nearest.
fn snapped(xy: P, points: &[P], profile: &[(P, P)], placed: impl Fn(P) -> Vec<(P, P)>) -> P {
    let mut near: Vec<(f64, P)> = points.iter().map(|&p| (dist(p, xy), p)).filter(|x| x.0 < SNAP).collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut best: Option<(f64, P)> = None;
    for &(_, p) in &near {
        let s: f64 = placed(p).into_iter().map(|l| shared(l, profile)).sum();
        if s > SAME && best.is_none_or(|b| s > b.0 + SAME) {
            best = Some((s, p));
        }
    }
    best.map(|b| b.1).or(near.first().map(|x| x.1)).unwrap_or(xy)
}

/// The parts of the lines covered an odd number of times.
fn cancel_shared(lines: Vec<(P, P)>) -> Vec<(P, P)> {
    let off = |(a, b): (P, P), p: P| ((b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)).abs() / dist(a, b);
    let mut left: Vec<(P, P)> = lines.into_iter().filter(|l| dist(l.0, l.1) > SAME).collect();
    let mut out = Vec::new();
    while let Some(first) = left.pop() {
        let (same, rest): (Vec<_>, Vec<_>) = left.into_iter().partition(|l| off(first, l.0) < SAME && off(first, l.1) < SAME);
        left = rest;
        let len = dist(first.0, first.1);
        let along = |p: P| ((p.0 - first.0 .0) * (first.1 .0 - first.0 .0) + (p.1 - first.0 .1) * (first.1 .1 - first.0 .1)) / len;
        let spans: Vec<(f64, f64, P, P)> = same.iter().chain([&first]).map(|&(p, q)| {
            if along(p) <= along(q) { (along(p), along(q), p, q) } else { (along(q), along(p), q, p) }
        }).collect();
        let mut cuts: Vec<(f64, P)> = spans.iter().flat_map(|s| [(s.0, s.2), (s.1, s.3)]).collect();
        cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
        cuts.dedup_by(|a, b| (a.0 - b.0).abs() < SAME);
        let mut open: Option<(P, P)> = None;
        for w in cuts.windows(2) {
            let mid = (w[0].0 + w[1].0) / 2.0;
            if spans.iter().filter(|s| s.0 < mid && mid < s.1).count() % 2 == 1 {
                open = Some((open.map_or(w[0].1, |o| o.0), w[1].1));
            } else {
                out.extend(open.take());
            }
        }
        out.extend(open);
    }
    out
}

fn point(sk: &mut Sketch, p: P) -> u32 {
    if let Some((&id, _)) = sk.points.iter().find(|(_, q)| dist(**q, p) < SAME) {
        return id;
    }
    let id = sk.points.keys().max().map_or(1, |m| m + 1);
    sk.points.insert(id, p);
    id
}

/// Reads the profile `profile` with the copies of the blocks whose records (offset, whether a
/// definition) follow it, up to `end`. False, and nothing changed, where any of it can't be read.
pub(super) fn merge(b: &[u8], tags: &Tags, profile: &mut Sketch, blocks: &[(usize, bool)], end: usize, old: bool) -> bool {
    match region(b, tags, profile, blocks, end, old) {
        Some(mut sk) => {
            sk.end = end;
            sk.kept_plane = profile.kept_plane;
            sk.planes = std::mem::take(&mut profile.planes);
            *profile = sk;
            true
        }
        None => false,
    }
}

fn region(b: &[u8], tags: &Tags, profile: &Sketch, blocks: &[(usize, bool)], end: usize, old: bool) -> Option<Sketch> {
    let first = blocks.first()?.0;
    let copies = placements(b, first, end);
    if copies.len() != blocks.iter().filter(|x| !x.1).count() {
        return None;
    }
    let (mut all, points) = own_curves(b, copies.last()?.at, end);
    let own = all.lines.clone();
    for copy in &copies {
        let at = blocks.iter().filter(|x| x.1 && x.0 < copy.at).map(|x| x.0).max()?;
        let stop = copies.iter().map(|c| c.at).find(|&c| c > at)?;
        let mut block = Sketch::new("block", at);
        read_sketch(b, tags, &mut block, at, stop, None, old);
        if !block.problems.is_empty() || block.lines.len() + block.arcs.len() + block.circles.len() == 0 {
            return None;
        }
        let base = base_point(b, at, stop)?;
        let (sin, cos) = copy.angle.sin_cos();
        // (the quarter turns' stored angles are a little off)
        let (sin, cos) = ((sin * 1e6).round() / 1e6, (cos * 1e6).round() / 1e6);
        let turned = |id: u32| {
            let p = block.points[&id];
            let (x, y) = (p.0 - base.0, p.1 - base.1);
            (x * cos - y * sin, x * sin + y * cos)
        };
        let lines: Vec<(P, P)> = block.lines.iter().enumerate().filter(|(i, _)| !block.construction.contains(i))
            .map(|(_, &(a, z))| (turned(a), turned(z))).collect();
        let moved = |to: P, p: P| (to.0 + p.0, to.1 + p.1);
        let to = snapped(copy.xy, &points, &own, |to| lines.iter().map(|&(a, z)| (moved(to, a), moved(to, z))).collect());
        let place = |id: u32| moved(to, turned(id));
        all.lines.extend(lines.iter().map(|&(a, z)| (moved(to, a), moved(to, z))));
        all.arcs.extend(block.arcs.iter().enumerate().filter(|(i, _)| !block.construction_arcs.contains(i)).map(|(_, &(a, z, m))| (place(a), place(z), place(m))));
        all.circles.extend(block.circles.iter().enumerate().filter(|(i, _)| !block.construction_circles.contains(i)).map(|(_, &(m, r))| (place(m), r)));
    }
    let mut sk = Sketch::new(&profile.name, profile.offset);
    for (p, q) in cancel_shared(all.lines) {
        let line = (point(&mut sk, p), point(&mut sk, q));
        sk.lines.push(line);
    }
    for (p, q, m) in all.arcs {
        let arc = (point(&mut sk, p), point(&mut sk, q), point(&mut sk, m));
        sk.arcs.push(arc);
    }
    for (m, r) in all.circles {
        let circle = (point(&mut sk, m), r);
        sk.circles.push(circle);
    }
    Some(sk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edge_a_copy_shares_with_the_profile_bounds_nothing() {
        // a notch's mouth lies in the side it is cut into
        let mut left = cancel_shared(vec![((0.0, 0.0), (1.0, 0.0)), ((0.6, 0.0), (0.4, 0.0))]);
        for l in &mut left {
            if l.0 .0 > l.1 .0 {
                *l = (l.1, l.0);
            }
        }
        left.sort_by(|a, b| a.0 .0.total_cmp(&b.0 .0));
        assert_eq!(left, [((0.0, 0.0), (0.4, 0.0)), ((0.6, 0.0), (1.0, 0.0))]);
    }
}
