//! Straight segments of a 3D sketch, from the model-space points' line handles.
//! Unknown, incomplete and curved handles leave the sketch marked partial.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::{find_in, f64_at, u16_at, u32_at};
use super::sketch::{param_value, parameter_records, Tags};
use super::{Dim, Handle, Relation, Sketch};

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

// --- a whole 3D sketch (see spatial.py) ---------------------------------------------------------
pub(super) const NO_ID: u32 = 0xffff_ffff;
const FIT: f64 = 1e-9; // metres
type P3 = [f64; 3];

/// A handle's class: its tag, or the class a new one brings in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Tag {
    Num(u16),
    New(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Point,
    Line,
    Arc,
    Plane,
}

const ROLES: [Option<Role>; 5] = [Some(Role::Point), Some(Role::Line), Some(Role::Arc), Some(Role::Plane), None];

fn role_of(class: &str) -> Option<Role> {
    match class {
        "sgPointHandle" => Some(Role::Point),
        "sgLineHandle" => Some(Role::Line),
        "sgArcHandle" => Some(Role::Arc),
        "sg3DPlaneHandle" => Some(Role::Plane),
        _ => None,
    }
}

/// A line's direction relation: the model axis it runs along.
fn axis_relation(kind: u32) -> Option<usize> {
    match kind {
        64 => Some(0),
        65 => Some(1),
        50 => Some(2),
        _ => None,
    }
}

type Op = (Role, usize);
type RawOp = (Tag, usize);

#[derive(Clone, Debug)]
pub struct SpatialPoint {
    /// The record's id, or NO_ID for a point SolidWorks keeps for itself.
    pub id: u32,
    /// 1 a sketch point, 0 a curve's end, 8 a point of referenced geometry.
    pub kind: u16,
    /// Its header says another entity or relation uses it.
    pub shared: bool,
    pub xyz: P3,
    pub handles: Vec<RawOp>,
}

#[derive(Clone, Debug)]
pub struct SpatialCurve {
    pub id: u32,
    /// Its ends (and an arc's centre), as positions among the point records.
    pub a: usize,
    pub c: usize,
    pub centre: Option<usize>,
    pub construction: bool,
    /// Geometry of the model the sketch refers to, not drawn in it.
    pub external: bool,
}

#[derive(Clone, Debug)]
pub struct SpatialPlane {
    pub origin: P3,
    pub x: P3,
    pub y: P3,
}

#[derive(Clone, Debug, Default)]
pub struct SpatialSketch {
    pub points: Vec<SpatialPoint>,
    pub lines: Vec<SpatialCurve>,
    pub arcs: Vec<SpatialCurve>,
    pub planes: Vec<SpatialPlane>,
    /// The relations that hold.
    pub relations: Vec<(u32, Vec<Op>)>,
    /// (name, value, operands) of the dimensions that hold.
    pub dims: Vec<(String, f64, Vec<Op>)>,
    /// Positions of the lines known to be straight.
    pub straight: BTreeSet<usize>,
    /// Names of dimensions whose operands don't measure their value.
    pub unread: Vec<String>,
}

/// What a file's 3D sketches so far have settled about its handle tags.
#[derive(Clone, Debug, Default)]
pub struct Learned {
    roles: HashMap<u16, Role>,
    straight: HashSet<Tag>,
}

fn sub(a: &P3, b: &P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: &P3, b: &P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: &P3, b: &P3) -> P3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn norm(a: &P3) -> f64 {
    dot(a, a).sqrt()
}

fn dist(a: &P3, b: &P3) -> f64 {
    norm(&sub(a, b))
}

/// The handle at k, `<class tag or new class> <u16 number> FF FF FF FF 00 00 00 00`, and the byte
/// after it.
fn raw_handle(b: &[u8], mut k: usize, end: usize) -> Option<(RawOp, usize)> {
    if k + 12 > end {
        return None;
    }
    let tag = if b[k..k + 2] == [0xff, 0xff] {
        let size = u16_at(b, k + 4) as usize;
        if size == 0 || size >= 64 || k + 6 + size + 10 > end {
            return None;
        }
        let name = &b[k + 6..k + 6 + size];
        if !name.iter().all(u8::is_ascii_alphanumeric) {
            return None;
        }
        k += 6 + size;
        Tag::New(String::from_utf8_lossy(name).into_owned())
    } else {
        let tag = u16_at(b, k);
        if tag & 0x8000 == 0 {
            return None;
        }
        k += 2;
        Tag::Num(tag)
    };
    (b[k + 2..k + 6] == [0xff; 4] && b[k + 6..k + 10] == [0; 4]).then(|| ((tag, u16_at(b, k) as usize), k + 10))
}

fn handles_at(b: &[u8], mut k: usize, end: usize) -> Vec<RawOp> {
    let mut out = Vec::new();
    while out.len() < 16 {
        let Some((op, next)) = raw_handle(b, k, end) else { break };
        out.push(op);
        k = next;
    }
    out
}

/// The sketch's points, lines, arcs and reference planes, each kind in record order: the number
/// the sketch's handles use (see the Python).
fn entity_records(b: &[u8], s: usize, e: usize) -> SpatialSketch {
    let one = 1.0f64.to_le_bytes();
    let mut heads = Vec::new();
    let mut i = s.max(4);
    while let Some(h) = find_in(b, &[0xff, 0xff], i, e) {
        i = h + 1;
        if h + 17 <= b.len() && h + 4 <= e && matches!(b[h + 2], 7 | 0x1f) && b[h + 3] == 0 {
            i = h + 4;
            if b[h + 13..h + 17] == [0, 0, 0x80, 0xbf] {
                heads.push(h);
            }
        }
    }
    let mut out = SpatialSketch::default();
    for (n, &h) in heads.iter().enumerate() {
        let end = heads.get(n + 1).map_or(e, |x| x - 4).min(h + 1200);
        let id = u32_at(b, h - 4);
        let external = h + 37 <= end && b[h + 33..h + 35] == [0x80, 0xbf] && b[h + 35..h + 37] != [0, 0];
        let mut from = h + 17;
        while let Some(j) = find_in(b, &one, from, end) {
            from = j + 1;
            let t = j + if b.get(j + 8..j + 16) == Some(&[0; 8][..]) { 16 } else { 8 };
            if t + 16 <= end && b[t + 8..t + 16] == (-1.0f64).to_le_bytes() {
                let (a, c, flag) = (u16_at(b, t) as usize, u16_at(b, t + 2) as usize, u16_at(b, t + 4));
                if flag <= 1 {
                    let arc = t + 30 <= end && b[t + 16..t + 20] == [1, 0, 0, 0] && b[t + 26..t + 30] == [0xfe, 0xff, 0xff, 0xff];
                    let curve = SpatialCurve {
                        id, a, c, centre: arc.then(|| u16_at(b, t + 20) as usize), construction: flag == 0, external,
                    };
                    if arc { out.arcs.push(curve) } else { out.lines.push(curve) }
                    break;
                }
            }
            if t + 28 <= end && b[t..t + 2] == [0x0e, 0] {
                let xyz = [f64_at(b, t + 2), f64_at(b, t + 10), f64_at(b, t + 18)];
                if xyz.iter().all(|v| v.is_finite() && v.abs() < 10.0) {
                    out.points.push(SpatialPoint {
                        id, kind: u16_at(b, t + 26), shared: b[h + 25..h + 27] == [2, 0], xyz, handles: handles_at(b, t + 30, end),
                    });
                    break;
                }
            }
            if t + 72 <= end {
                let v = |k: usize| [f64_at(b, t + 8 * k), f64_at(b, t + 8 * k + 8), f64_at(b, t + 8 * k + 16)];
                let (o, x, y) = (v(0), v(3), v(6));
                if [o, x, y].iter().flatten().all(|w| w.is_finite() && w.abs() < 1e3)
                    && (norm(&x) - 1.0).abs() < 1e-9 && (norm(&y) - 1.0).abs() < 1e-9 && dot(&x, &y).abs() < 1e-9
                {
                    out.planes.push(SpatialPlane { origin: o, x, y });
                    break;
                }
            }
        }
    }
    out
}

/// An operand's geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Point(P3),
    /// Its ends.
    Line(P3, P3),
    /// Its centre and radius.
    Arc(P3, f64),
    /// Its origin and normal.
    Plane(P3, P3),
}

fn entity(sk: &SpatialSketch, (role, n): Op) -> Option<Shape> {
    let at = |i: usize| sk.points.get(i).map(|p| p.xyz);
    match role {
        Role::Point => at(n).map(Shape::Point),
        Role::Plane => sk.planes.get(n).map(|p| Shape::Plane(p.origin, cross(&p.x, &p.y))),
        Role::Line => {
            let c = sk.lines.get(n)?;
            let (a, d) = (at(c.a)?, at(c.c)?);
            (dist(&a, &d) > FIT).then_some(Shape::Line(a, d))
        }
        Role::Arc => {
            let c = sk.arcs.get(n)?;
            let (a, d, o) = (at(c.a)?, at(c.c)?, at(c.centre?)?);
            ((dist(&o, &a) - dist(&o, &d)).abs() < FIT).then(|| Shape::Arc(o, dist(&o, &a)))
        }
    }
}

/// How far a point is from an operand (a line and a plane unbounded).
fn apart(g: &Shape, p: &P3) -> f64 {
    match g {
        Shape::Point(q) => dist(q, p),
        Shape::Line(a, c) => {
            let u = sub(c, a);
            norm(&cross(&sub(p, a), &u)) / norm(&u)
        }
        Shape::Plane(o, n) => dot(&sub(p, o), n).abs(),
        Shape::Arc(o, r) => (dist(o, p) - r).abs(),
    }
}

/// The operands' geometry, points apart from the rest; None where one names no complete entity,
/// or is named twice (an entity is not related to itself).
fn operands(sk: &SpatialSketch, ops: &[Op]) -> Option<(Vec<P3>, Vec<Shape>)> {
    if ops.iter().collect::<HashSet<_>>().len() < ops.len() {
        return None;
    }
    let (mut points, mut others) = (Vec::new(), Vec::new());
    for op in ops {
        match entity(sk, *op)? {
            Shape::Point(p) => points.push(p),
            g => others.push(g),
        }
    }
    Some((points, others))
}

fn relation_holds(sk: &SpatialSketch, kind: u32, ops: &[Op]) -> bool {
    let Some((points, others)) = operands(sk, ops) else { return false };
    if let Some(axis) = axis_relation(kind) {
        let (true, [Shape::Line(a, c)]) = (points.is_empty(), &others[..]) else { return false };
        let u = sub(c, a);
        return (0..3).all(|i| i == axis || u[i].abs() < FIT);
    }
    match (kind, &points[..], &others[..]) {
        (9, [p], [g]) => apart(g, p) < FIT,
        (9, [q, p], []) => dist(q, p) < FIT,
        (10, [p], [Shape::Arc(o, _)]) => dist(o, p) < FIT,
        (13, [p], [g, k]) => [g, k].iter().all(|g| !matches!(g, Shape::Plane(..)) && apart(g, p) < FIT),
        _ => false,
    }
}

fn dimension_holds(sk: &SpatialSketch, value: f64, ops: &[Op]) -> bool {
    let Some((points, others)) = operands(sk, ops) else { return false };
    match (&points[..], &others[..]) {
        ([], [Shape::Line(a, c)]) => (dist(a, c) - value).abs() < FIT,
        ([p], [g]) => !matches!(g, Shape::Arc(..)) && (apart(g, p) - value).abs() < FIT,
        ([q, p], []) => (dist(q, p) - value).abs() < FIT,
        ([], [g @ Shape::Line(a, c), Shape::Line(d, f)]) => {
            let (u, v) = (sub(c, a), sub(f, d));
            norm(&cross(&u, &v)) < FIT * norm(&u) && (apart(g, d) - value).abs() < FIT
        }
        _ => false,
    }
}

type RawRelation = (u32, Vec<RawOp>);
type RawDim = (String, f64, Vec<RawOp>);

fn named(roles: &HashMap<Tag, Option<Role>>, ops: &[RawOp]) -> Option<Vec<Op>> {
    ops.iter().map(|(t, n)| roles.get(t).copied().flatten().map(|r| (r, *n))).collect()
}

/// What each handle class tag names: the roles under which most of the sketch's own relations,
/// dimensions and curve ends agree with its geometry (see the Python).
fn handle_roles(sk: &SpatialSketch, tags: &Tags, relations: &[RawRelation], dims: &[RawDim], learned: &mut Learned) -> HashMap<Tag, Option<Role>> {
    let ends: Vec<(usize, &Tag, usize)> =
        sk.points.iter().enumerate().flat_map(|(i, p)| p.handles.iter().map(move |(t, n)| (i, t, *n))).collect();
    let mut out: HashMap<Tag, Option<Role>> = HashMap::new();
    let mut free: Vec<u16> = Vec::new();
    let every = ends.iter().map(|x| x.1).chain(relations.iter().flat_map(|r| r.1.iter().map(|o| &o.0)))
        .chain(dims.iter().flat_map(|d| d.2.iter().map(|o| &o.0)));
    for t in every {
        match t {
            Tag::New(name) => { out.insert(t.clone(), role_of(name)); }
            Tag::Num(n) => if !free.contains(n) { free.push(*n) },
        }
    }
    let declared = |t: u16| tags.get(&(t as u32)).and_then(|c| role_of(c));
    if free.is_empty() || free.len() > 5 {
        out.extend(free.iter().map(|&t| (Tag::Num(t), declared(t))));
        return out;
    }
    let mut best: Vec<Vec<Option<Role>>> = Vec::new();
    let mut top = 0;
    for code in 0..ROLES.len().pow(free.len() as u32) {
        let choice: Vec<Option<Role>> = (0..free.len()).map(|i| ROLES[code / ROLES.len().pow(i as u32) % ROLES.len()]).collect();
        let used: Vec<Role> = choice.iter().flatten().copied().collect();
        if used.iter().collect::<HashSet<_>>().len() < used.len() {
            continue; // a class has one tag
        }
        let mut roles = out.clone();
        roles.extend(free.iter().zip(&choice).map(|(&t, &r)| (Tag::Num(t), r)));
        let mut n = 0;
        for (i, t, k) in &ends {
            let curves = match roles[*t] {
                Some(Role::Line) => &sk.lines,
                Some(Role::Arc) => &sk.arcs,
                _ => continue,
            };
            n += curves.get(*k).is_some_and(|c| *i == c.a || *i == c.c) as usize;
        }
        n += relations.iter().filter(|(kind, ops)| named(&roles, ops).is_some_and(|o| relation_holds(sk, *kind, &o))).count();
        n += dims.iter().filter(|(_, value, ops)| named(&roles, ops).is_some_and(|o| dimension_holds(sk, *value, &o))).count();
        if n > top {
            top = n;
            best = vec![choice];
        } else if n == top && n > 0 {
            best.push(choice);
        }
    }
    for (i, &t) in free.iter().enumerate() {
        let found: HashSet<Option<Role>> = best.iter().map(|c| c[i]).collect();
        let role = if found.len() == 1 {
            let role = found.into_iter().next().unwrap();
            if let Some(r) = role {
                learned.roles.insert(t, r);
            }
            role
        } else {
            [learned.roles.get(&t).copied(), declared(t)].into_iter().find(|r| r.is_some() && found.contains(r)).flatten()
        };
        out.insert(Tag::Num(t), role);
    }
    out
}

/// A relation's type and operands: u32 type, u32 2, 4 zero bytes (or 2), `FE FF 00 00`, handles.
fn raw_relations(b: &[u8], s: usize, e: usize) -> Vec<RawRelation> {
    let mut out = Vec::new();
    let mut i = s;
    while i + 14 <= e {
        let head = b[i + 1..i + 10] == [0, 0, 0, 2, 0, 0, 0, 0, 0];
        let long = i + 16 <= e && b[i + 10..i + 16] == [0, 0, 0xfe, 0xff, 0, 0];
        let end = if !head { None } else if long { Some(i + 16) } else if b[i + 10..i + 14] == [0xfe, 0xff, 0, 0] { Some(i + 14) } else { None };
        let Some(end) = end else { i += 1; continue };
        let ops = handles_at(b, end, e);
        if !ops.is_empty() {
            out.push((b[i] as u32, ops));
        }
        i = end;
    }
    out
}

/// A 3D sketch's entities, and the relations and dimensions that its geometry confirms.
pub fn read_spatial_sketch(b: &[u8], s: usize, e: usize, tags: &Tags, learned: &mut Learned) -> SpatialSketch {
    let e = e.min(b.len());
    let mut sk = entity_records(b, s, e);
    if sk.points.is_empty() {
        return sk;
    }
    let relations = raw_relations(b, s, e);
    // a dimension's parameter is written again at each change: the last value is the current one,
    // and the last record with handles names what it measures
    let params = parameter_records(b, s, e);
    let mut current: indexmap::IndexMap<String, (f64, Vec<RawOp>)> = indexmap::IndexMap::new();
    for (n, (j, name)) in params.iter().enumerate() {
        let end = params.get(n + 1).map_or(e, |x| x.0).min(j + 160);
        let Some(value) = param_value(b, *j) else { continue };
        if *j == 0 || b[j - 1] & 0x80 == 0 {
            continue;
        }
        let ops = (j + 4..end.saturating_sub(11).max(j + 4)).map(|k| handles_at(b, k, end)).find(|x| !x.is_empty())
            .or_else(|| current.get(name).map(|c| c.1.clone())).unwrap_or_default();
        current.insert(name.clone(), (value.abs(), ops));
    }
    let dims: Vec<RawDim> = current.iter().filter(|(_, c)| !c.1.is_empty()).map(|(n, c)| (n.clone(), c.0, c.1.clone())).collect();
    let roles = handle_roles(&sk, tags, &relations, &dims, learned);

    sk.relations = relations.iter().filter_map(|(kind, ops)| named(&roles, ops).map(|o| (*kind, o)))
        .filter(|(kind, ops)| relation_holds(&sk, *kind, ops)).collect();
    // A curve of a kind not read can look like a line's record. A line is one whose ends both name
    // it by a tag that is the line class, or that a relation or dimension only a straight line
    // can meet has used.
    learned.straight.extend(roles.keys().filter(|t| match t {
        Tag::New(name) => name == "sgLineHandle",
        Tag::Num(n) => tags.get(&(*n as u32)).is_some_and(|c| c == "sgLineHandle"),
    }).cloned());
    for (kind, ops) in &relations {
        if axis_relation(*kind).is_some() && named(&roles, ops).is_some_and(|o| relation_holds(&sk, *kind, &o)) {
            learned.straight.insert(ops[0].0.clone());
        }
    }
    for (_, value, ops) in &dims {
        if named(&roles, ops).is_some_and(|o| matches!(o[..], [(Role::Line, _), (Role::Line, _)]) && dimension_holds(&sk, *value, &o)) {
            learned.straight.extend(ops.iter().map(|o| o.0.clone()));
        }
    }
    sk.straight = (0..sk.lines.len()).filter(|&k| {
        let c = &sk.lines[k];
        entity(&sk, (Role::Line, k)).is_some() && [c.a, c.c].iter().all(|&i| sk.points[i].handles.iter()
            .any(|(t, n)| learned.straight.contains(t) && roles.get(t) == Some(&Some(Role::Line)) && *n == k))
    }).collect();
    sk.unread = current.iter().filter(|(_, c)| c.1.is_empty()).map(|(n, _)| n.clone()).collect();
    for (name, value, ops) in dims {
        match named(&roles, &ops) {
            Some(o) if dimension_holds(&sk, value, &o) => sk.dims.push((name, value, o)),
            _ => sk.unread.push(name),
        }
    }
    sk
}

/// Whether a sketch's records are a 3D sketch's: its points hold x, y, z (`0E 00`), and none is a
/// point of a plane sketch (`1E 00`).
pub fn is_spatial(b: &[u8], s: usize, e: usize) -> bool {
    let e = e.min(b.len());
    entity_records(b, s, e).points.iter().any(|p| p.id != NO_ID)
        && find_in(b, &[0xf0, 0x3f, 0x1e, 0], s, e).is_none()
        && find_in(b, &[0xf0, 0x3f, 0, 0, 0, 0, 0, 0, 0, 0, 0x1e, 0], s, e).is_none()
}

fn handle(class: &str, id: usize) -> Handle {
    Handle { cls: class.into(), id: id as u32 }
}

/// A Hole Wizard's 3D placement sketch as a sketch on the plane its points are held on, with its
/// dimensions (see the Python). None where the points or their plane aren't recorded.
/// `frame`: the plane's x and y axes and a point on it, where something else records them; the
/// points must lie on it.
pub fn hole_placement(name: &str, offset: usize, sk3: &SpatialSketch, frame: Option<(P3, P3, P3)>) -> Option<Sketch> {
    let real: Vec<usize> = (0..sk3.points.len()).filter(|&i| sk3.points[i].id != NO_ID).collect();
    let drill: Vec<usize> = real.iter().copied().filter(|&i| sk3.points[i].kind == 1).collect();
    let held = |i: usize| -> BTreeSet<usize> {
        sk3.relations.iter().filter(|(kind, ops)| *kind == 9 && ops.contains(&(Role::Point, i)))
            .flat_map(|(_, ops)| ops.iter().filter(|o| o.0 == Role::Plane).map(|o| o.1)).collect()
    };
    let common = drill.iter().map(|&i| held(i)).reduce(|a, b| &a & &b)?;
    let (x, y, origin) = match frame {
        Some(frame) => frame,
        None => {
            let pl = &sk3.planes[*common.first()?];
            (pl.x, pl.y, pl.origin)
        }
    };
    let n = cross(&x, &y);
    let d = dot(&origin, &n);
    let o = [n[0] * d, n[1] * d, n[2] * d];
    let on = |i: usize| dot(&sub(&sk3.points[i].xyz, &o), &n).abs() < if frame.is_some() { 1e-7 } else { FIT };
    if frame.is_some() && !drill.iter().all(|&i| on(i)) {
        return None;
    }

    // the model's edges only where a dimension or relation is taken from them
    let used: HashSet<usize> = sk3.relations.iter().flat_map(|r| &r.1).chain(sk3.dims.iter().flat_map(|d| &d.2))
        .filter(|o| o.0 == Role::Line).map(|o| o.1).collect();
    let keep: Vec<usize> = (0..sk3.lines.len()).filter(|&k| {
        let c = &sk3.lines[k];
        (if c.external { used.contains(&k) } else { c.id != NO_ID }) && entity(sk3, (Role::Line, k)).is_some() && on(c.a) && on(c.c)
    }).collect();
    let ends: BTreeSet<usize> = keep.iter().flat_map(|&k| [sk3.lines[k].a, sk3.lines[k].c]).collect();

    // a referenced point that something else in the sketch uses may be a hole's too: a second choice
    let extra: Vec<usize> = real.iter().copied().filter(|&i| sk3.points[i].kind == 8 && sk3.points[i].shared && !ends.contains(&i) && on(i)
        && drill.iter().all(|&q| dist(&sk3.points[i].xyz, &sk3.points[q].xyz) >= FIT)).collect();
    let mut sk = Sketch::new(name, offset);
    sk.points.insert(1, (0.0, 0.0));
    sk.point_flags.insert(1, 0);
    let all: BTreeSet<usize> = drill.iter().chain(&extra).chain(&ends).copied().collect();
    for i in all {
        let p = sub(&sk3.points[i].xyz, &o);
        sk.points.insert(i as u32 + 2, (dot(&p, &x), dot(&p, &y)));
        sk.point_flags.insert(i as u32 + 2, if drill.contains(&i) { 2 } else if extra.contains(&i) { 1 } else { 0 });
    }
    sk.placed_points = drill.iter().map(|&i| i as u32 + 2).collect();
    for &k in &keep {
        let c = &sk3.lines[k];
        let (a, b) = (c.a as u32 + 2, c.c as u32 + 2);
        sk.lines.push((a, b));
        sk.curve_of.insert(("line".into(), k as u16), format!("l{}", sk.lines.len()));
        if c.construction || c.external {
            sk.construction.insert(sk.lines.len() - 1);
        }
        if c.external {
            sk.fixed_points.extend([a, b]);
        }
    }
    let has = |sk: &Sketch, op: &Op| match op.0 {
        Role::Point => sk.points.contains_key(&(op.1 as u32 + 2)),
        Role::Line => keep.contains(&op.1),
        _ => false,
    };
    for (kind, ops) in &sk3.relations {
        if !ops.iter().all(|o| has(&sk, o)) {
            continue;
        }
        if axis_relation(*kind).is_some() {
            let (a, c) = sk.lines[keep.iter().position(|&k| k == ops[0].1)?];
            let (p, q) = (sk.points[&a], sk.points[&c]);
            let u = ((p.0 - q.0).abs(), (p.1 - q.1).abs());
            if u.0.min(u.1) < FIT {
                sk.relations.push(Relation { kind: if u.1 < FIT { 4 } else { 5 }, groups: vec![vec![handle("line", ops[0].1)]] });
            }
        } else if matches!(kind, 9 | 13) {
            let group = ops.iter().map(|o| if o.0 == Role::Point { handle("point", o.1 + 1) } else { handle("line", o.1) }).collect();
            sk.relations.push(Relation { kind: *kind, groups: vec![group] });
        }
    }
    for (nm, value, ops) in &sk3.dims {
        let count = |role: Role| ops.iter().filter(|o| o.0 == role).count();
        let mut handles: Vec<Handle> = ops.iter().map(|o| if o.0 == Role::Point { handle("sgPointHandle", o.1 + 1) } else { handle("sgLineHandle", o.1) }).collect();
        let mut class = match (count(Role::Point), count(Role::Line), ops.len()) {
            (2, 0, 2) => Some("sgPntPntDist"),
            (1, 1, 2) => Some("sgPntLineDist"),
            (0, 2, 2) => Some("sgLLDist"),
            _ => None,
        }.filter(|_| ops.iter().all(|o| has(&sk, o)));
        if (count(Role::Point), count(Role::Plane), ops.len()) == (1, 1, 2) {
            // a model plane square to this one, through its origin: a run along the sketch's x or y
            let point = *ops.iter().find(|o| o.0 == Role::Point)?;
            let Some(Shape::Plane(po, pn)) = ops.iter().find(|o| o.0 == Role::Plane).and_then(|o| entity(sk3, *o)) else { continue };
            if has(&sk, &point) && dot(&sub(&po, &o), &pn).abs() < FIT {
                class = [("sgPntPntHorDist", x), ("sgPntPntVertDist", y)].iter().find(|(_, a)| (dot(a, &pn).abs() - 1.0).abs() < 1e-9).map(|c| c.0);
                handles = vec![handle("sgPointHandle", 0), handle("sgPointHandle", point.1 + 1)];
            }
        }
        match class {
            Some(class) => sk.dims.push(Dim { name: nm.clone(), cls: class.into(), value: *value, handles }),
            None => sk.problems.push(format!("3D sketch: dimension {nm} is not carried over")),
        }
    }
    sk.problems.extend(sk3.unread.iter().map(|nm| format!("3D sketch: dimension {nm} not read")));
    sk.add_plane(&([x, y, n], o), "the plane its 3D sketch's points are held on", false);
    Some(sk)
}

/// What a dimension of a 3D sketch written in model space is taken from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hold {
    /// A sketch point, by record position.
    Point,
    /// A line's first and second end, by curve number.
    Start,
    End,
    /// The model's plane across X, Y or Z (0, 1, 2), the point in front of it or behind.
    Plane,
    Behind,
}

pub type SpatialDim = (String, f64, [(Hold, usize); 2]);

/// A 3D sketch whose lines close into loops on one plane across a model axis, as an ordinary
/// sketch on that plane, which a feature can take as its profile.
fn flat_loops(name: &str, offset: usize, lines: &BTreeMap<usize, (P3, P3)>) -> Option<Sketch> {
    const NEAR: f64 = 1e-7; // metres
    if lines.len() < 3 {
        return None;
    }
    let first = lines.values().next()?.0;
    let axis = (0..3).find(|&i| lines.values().all(|(a, c)| (a[i] - first[i]).abs() < NEAR && (c[i] - first[i]).abs() < NEAR))?;
    let frame = *super::STANDARD_PLANES.iter().find(|f| f[2][axis].abs() > 0.5)?;
    let mut origin = [0.0; 3];
    origin[axis] = first[axis];
    let mut pts: Vec<P3> = Vec::new();
    let mut uses: Vec<usize> = Vec::new();
    let mut sk = Sketch::new(name, offset);
    for (&k, ends) in lines {
        let ids = [ends.0, ends.1].map(|p| {
            let n = pts.iter().position(|q| (0..3).all(|i| (p[i] - q[i]).abs() < NEAR)).unwrap_or_else(|| {
                pts.push(p);
                uses.push(0);
                pts.len() - 1
            });
            uses[n] += 1;
            n as u32 + 1
        });
        if ids[0] == ids[1] {
            return None;
        }
        sk.lines.push((ids[0], ids[1]));
        sk.curve_of.insert(("line".into(), k as u16), format!("l{}", sk.lines.len()));
    }
    if uses.iter().any(|&n| n != 2) {
        return None;
    }
    for (n, p) in pts.iter().enumerate() {
        let at = |axis: [f64; 3]| (0..3).map(|i| (p[i] - origin[i]) * axis[i]).sum::<f64>();
        sk.points.insert(n as u32 + 1, (at(frame[0]), at(frame[1])));
    }
    sk.add_plane(&(frame, origin), "a 3D sketch's loops, on the plane they lie on", false);
    Some(sk)
}

/// The dimensions of a flat 3D sketch between its lines and points, on the sketch made of its
/// loops (`flat_loops`): a line they measure from that is no side of a loop (a centre line) comes
/// along as a construction line. One that measures from off that plane is named as not carried.
fn flat_dims(sk: &mut Sketch, sk3: &SpatialSketch, sides: &BTreeMap<usize, (P3, P3)>) {
    const NEAR: f64 = 1e-7; // metres
    let Some(&(([x, y, n], origin), _)) = sk.planes.first() else { return };
    let same = |p: P3, q: (f64, f64)| {
        let d = sub(&p, &origin);
        (dot(&d, &x) - q.0).abs() < NEAR && (dot(&d, &y) - q.1).abs() < NEAR
    };
    let on = |p: P3| dot(&sub(&p, &origin), &n).abs() < NEAR;
    for (nm, value, ops) in &sk3.dims {
        let mut handles = Vec::new();
        for &op in ops {
            match entity(sk3, op) {
                Some(Shape::Line(a, c)) if on(a) && on(c) => {
                    let known = sk.curve_of.iter().filter(|(k, _)| k.0 == "line").find_map(|(k, _)| {
                        let &(i, j) = sides.keys().position(|s| *s == k.1 as usize).and_then(|n| sk.lines.get(n))?;
                        let (p, q) = (sk.points[&i], sk.points[&j]);
                        ((same(a, p) && same(c, q)) || (same(a, q) && same(c, p))).then_some(k.1)
                    });
                    let id = known.unwrap_or_else(|| {
                        let id = sk.curve_of.keys().filter(|k| k.0 == "line").map(|k| k.1).max().unwrap_or(0) + 1;
                        let ends = [a, c].map(|p| {
                            sk.points.iter().find(|(_, q)| same(p, **q)).map(|(i, _)| *i).unwrap_or_else(|| {
                                let i = sk.points.keys().max().copied().unwrap_or(0) + 1;
                                let d = sub(&p, &origin);
                                sk.points.insert(i, (dot(&d, &x), dot(&d, &y)));
                                i
                            })
                        });
                        sk.lines.push((ends[0], ends[1]));
                        sk.construction.insert(sk.lines.len() - 1);
                        sk.curve_of.insert(("line".into(), id), format!("l{}", sk.lines.len()));
                        // (a centre line through the origin stays there: what is measured
                        // from it moves)
                        let (p, q) = (sk.points[&ends[0]], sk.points[&ends[1]]);
                        if (p.0 * (q.1 - p.1) - p.1 * (q.0 - p.0)).abs() < NEAR * NEAR {
                            sk.fixed_points.extend(ends);
                        }
                        id
                    });
                    handles.push(handle("sgLineHandle", id as usize));
                }
                Some(Shape::Point(p)) if on(p) => {
                    let Some(i) = sk.points.iter().find(|(_, q)| same(p, **q)).map(|(i, _)| *i) else { break };
                    handles.push(handle("sgPointHandle", i as usize));
                }
                _ => break,
            }
        }
        let lines = handles.iter().filter(|h| h.cls == "sgLineHandle").count();
        let class = match (handles.len() == 2 && ops.len() == 2, lines) {
            (true, 0) => Some("sgPntPntDist"),
            (true, 1) => Some("sgPntLineDist"),
            (true, 2) => Some("sgLLDist"),
            _ => None,
        };
        match class {
            Some(class) => sk.dims.push(Dim { name: nm.clone(), cls: class.into(), value: *value, handles }),
            None => sk.problems.push(format!("3D sketch: dimension {nm} is not carried over")),
        }
    }
    sk.problems.extend(sk3.unread.iter().map(|nm| format!("3D sketch: dimension {nm} not read")));
}

/// A 3D sketch that isn't a hole's placement, in model space: its lines and its own points.
/// `lines`: those read from the declared line handles alone. None where it has neither.
pub fn drawn_sketch(name: &str, offset: usize, sk3: &SpatialSketch, lines: Vec<SpatialLine>) -> Option<Sketch> {
    let drawn = |c: &SpatialCurve| c.id != NO_ID && !c.construction && !c.external;
    let mut found: BTreeMap<usize, (P3, P3)> = lines.into_iter().map(|(cid, a, c)| (cid as usize, (a, c))).collect();
    let line = |k: usize| match entity(sk3, (Role::Line, k)) {
        Some(Shape::Line(a, c)) => Some((a, c)),
        _ => None,
    };
    for &k in sk3.straight.iter().filter(|&&k| drawn(&sk3.lines[k])) {
        if let Some(ends) = line(k) {
            found.entry(k).or_insert(ends);
        }
    }
    let points: Vec<(usize, P3)> = sk3.points.iter().enumerate().filter(|(_, p)| p.id != NO_ID && p.kind == 1).map(|(i, p)| (i, p.xyz)).collect();
    if found.is_empty() && points.is_empty() {
        return None;
    }
    let mut sk = Sketch::new(name, offset);
    if sk3.lines.iter().enumerate().any(|(k, c)| drawn(c) && !found.contains_key(&k)) || sk3.arcs.iter().any(drawn) {
        sk.problems.push("3D sketch: straight handles read; remaining entities and path selection unresolved".into());
    }
    // (arcs aren't read here, so loops of the lines alone are the whole profile)
    if !sk3.arcs.iter().any(drawn) {
        if let Some(mut flat) = flat_loops(name, offset, &found) {
            flat_dims(&mut flat, sk3, &found);
            return Some(flat);
        }
    }
    let mut at: HashMap<usize, (Hold, usize)> = points.iter().map(|&(i, _)| (i, (Hold::Point, i))).collect();
    for (&k, ends) in &found {
        if line(k) == Some(*ends) {
            at.entry(sk3.lines[k].a).or_insert((Hold::Start, k));
            at.entry(sk3.lines[k].c).or_insert((Hold::End, k));
        }
    }
    for (nm, value, ops) in &sk3.dims {
        let mut out = Vec::new();
        for &(role, n) in ops {
            match role {
                Role::Point => out.push(at.get(&n).copied()),
                Role::Line if ops.len() == 1 => out.extend([at.get(&sk3.lines[n].a).copied(), at.get(&sk3.lines[n].c).copied()]),
                Role::Plane => out.push((|| {
                    let Some(Shape::Plane(o, u)) = entity(sk3, (role, n)) else { return None };
                    let axis = (0..3).find(|&i| (u[i].abs() - 1.0).abs() < 1e-9)?;
                    let p = sk3.points[ops.iter().find(|o| o.0 == Role::Point)?.1].xyz;
                    (o[axis].abs() < FIT).then_some((if p[axis] >= 0.0 { Hold::Plane } else { Hold::Behind }, axis))
                })()),
                _ => out.push(None),
            }
        }
        match out[..] {
            [Some(a), Some(b)] if matches!(a.0, Hold::Plane | Hold::Behind) => sk.spatial_dims.push((nm.clone(), *value, [b, a])),
            [Some(a), Some(b)] => sk.spatial_dims.push((nm.clone(), *value, [a, b])),
            _ => sk.problems.push(format!("3D sketch: dimension {nm} is not carried over")),
        }
    }
    sk.problems.extend(sk3.unread.iter().map(|nm| format!("3D sketch: dimension {nm} not read")));
    sk.spatial_lines = found.into_iter().map(|(k, (a, c))| (k as u16, a, c)).collect();
    sk.spatial_points = points;
    sk.add_plane(&(super::STANDARD_PLANES[0], [0.0, 0.0, 0.0]), "3D sketch in model coordinates", false);
    Some(sk)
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

/// The same made-up sketches as the Python's tests/test_spatial_sketches.py.
#[cfg(test)]
mod reader_tests {
    use super::*;
    use crate::design::sketch_feature;

    // any tags: their classes come from the evidence
    const POINT: u16 = 0x8526;
    const LINE: u16 = 0x8426;
    const PLANE: u16 = 0x8cdb;
    const NONE: u32 = u32::MAX;
    const RIGHT: [P3; 3] = [[0.0; 3], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
    const TOP_FACE: [P3; 3] = [[0.0, 0.03, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]];

    fn put(b: &mut Vec<u8>, vs: &[f64]) {
        for v in vs { b.extend(v.to_le_bytes()); }
    }

    fn put16(b: &mut Vec<u8>, vs: &[u16]) {
        for v in vs { b.extend(v.to_le_bytes()); }
    }

    fn head(id: u32, external: bool, shared: bool) -> Vec<u8> {
        let mut b = vec![0u8; 39];
        b[0..4].copy_from_slice(&id.to_le_bytes());
        b[4..8].copy_from_slice(&[0xff, 0xff, 0x1f, 0]);
        b[17..21].copy_from_slice(&[0, 0, 0x80, 0xbf]);
        b[27..31].copy_from_slice(if shared { &[4, 0, 2, 0] } else { &[5, 0, 1, 0] });
        b[37..39].copy_from_slice(&[0x80, 0xbf]);
        if external { b.extend([0x40, 0x85]); b.extend([0; 30]); } else { b.extend([0; 14]); }
        put(&mut b, &[1.0]);
        b.extend([0; 8]);
        b
    }

    fn handle(b: &mut Vec<u8>, tag: u16, n: u16) {
        put16(b, &[tag, n]);
        b.extend([0xff; 4]);
        b.extend([0; 4]);
    }

    fn point(id: u32, xyz: P3, kind: u16, on: &[u16], shared: bool) -> Vec<u8> {
        let mut b = head(id, false, shared);
        put16(&mut b, &[14]);
        put(&mut b, &xyz);
        put16(&mut b, &[kind, on.len() as u16]);
        for &n in on { handle(&mut b, LINE, n); }
        b.extend([0; 20]);
        b
    }

    fn line(id: u32, a: u16, c: u16, construction: bool, external: bool) -> Vec<u8> {
        let mut b = head(id, external, true);
        put16(&mut b, &[a, c, !construction as u16, 0]);
        put(&mut b, &[-1.0]);
        b.extend([0; 24]);
        b
    }

    fn plane(id: u32, at: [P3; 3]) -> Vec<u8> {
        let mut b = head(id, true, true);
        for v in at { put(&mut b, &v); }
        b.extend([0; 24]);
        b
    }

    fn dim(name: &str, value: f64, ops: &[(u16, u16)]) -> Vec<u8> {
        let mut b = vec![4, 0x80, 0xff, 0xfe, 0xff, name.len() as u8];
        for c in name.encode_utf16() { put16(&mut b, &[c]); }
        b.extend([0; 7]);
        b.push(0x40);
        b.extend([0xff; 4]);
        b.extend([0; 4]);
        b.extend([0xff, 0xfe, 0xff, 0, 0, 0]);
        put(&mut b, &[value]);
        b.extend([0; 30]);
        for &(tag, n) in ops { handle(&mut b, tag, n); }
        b.extend([0; 40]);
        b
    }

    fn relation(kind: u32, ops: &[(u16, u16)]) -> Vec<u8> {
        let mut b = kind.to_le_bytes().to_vec();
        b.extend([2, 0, 0, 0, 0, 0, 0, 0, 0xfe, 0xff, 0, 0]);
        for &(tag, n) in ops { handle(&mut b, tag, n); }
        b.extend([0; 20]);
        b
    }

    /// Two holes on a face 30 mm up: 40 mm from the Right plane, 25 mm from a model edge; the
    /// second on the crossing of two lines drawn along X and Z.
    fn placement() -> Vec<u8> {
        [
            point(1, [0.04, 0.03, -0.01], 1, &[], true), point(NONE, [0.0; 3], 0, &[], true),
            point(2, [-0.02, 0.03, -0.07], 1, &[], true),
            point(3, [0.1, 0.03, 0.015], 8, &[], false), point(4, [-0.1, 0.03, 0.015], 8, &[], false),
            point(5, [0.05, 0.03, -0.07], 0, &[1], true), point(6, [-0.05, 0.03, -0.07], 0, &[1], true),
            point(7, [-0.02, 0.03, 0.02], 0, &[2], true), point(8, [-0.02, 0.03, -0.09], 0, &[2], true),
            line(1, 3, 4, true, true), line(2, 5, 6, true, false), line(3, 7, 8, true, false),
            plane(1, TOP_FACE), plane(2, RIGHT),
            dim("D1", 0.011, &[(POINT, 0), (PLANE, 1)]), dim("D1", 0.04, &[(POINT, 0), (PLANE, 1)]),
            dim("D2", 0.012, &[(POINT, 0), (LINE, 0)]), dim("D2", 0.025, &[]), dim("D3", 0.5, &[(POINT, 0), (LINE, 2)]),
            relation(9, &[(PLANE, 0), (POINT, 0)]), relation(9, &[(PLANE, 0), (POINT, 2)]),
            relation(64, &[(LINE, 1)]), relation(50, &[(LINE, 2)]), relation(13, &[(LINE, 1), (LINE, 2), (POINT, 2)]),
        ].concat()
    }

    fn read(b: &[u8], tags: &Tags) -> SpatialSketch {
        read_spatial_sketch(b, 0, b.len(), tags, &mut Learned::default())
    }

    #[test]
    fn only_confirmed_dimensions_are_kept_whatever_the_declared_classes() {
        let b = placement();
        let tags = [(POINT as u32, "sgLineHandle".to_string()), (LINE as u32, "sgArcHandle".to_string())].into_iter().collect();
        let sk = read(&b, &tags);
        assert_eq!((sk.points.len(), sk.lines.len(), sk.arcs.len(), sk.planes.len()), (9, 3, 0, 2));
        assert_eq!(sk.dims, vec![
            ("D1".to_string(), 0.04, vec![(Role::Point, 0), (Role::Plane, 1)]),
            ("D2".to_string(), 0.025, vec![(Role::Point, 0), (Role::Line, 0)])]);
        assert_eq!(sk.unread, ["D3"]);
        assert!(sk.relations.contains(&(13, vec![(Role::Line, 1), (Role::Line, 2), (Role::Point, 2)])));
        assert!(is_spatial(&b, 0, b.len()));
    }

    #[test]
    fn placement_dimensions_drive_the_written_sketch() {
        let mut b = placement();
        let mut sk = hole_placement("P", 0, &read(&b, &Tags::default()), None).unwrap();
        let ([_, _, n], o) = sk.plane().unwrap();
        assert_eq!((n, o), ([0.0, 1.0, 0.0], [0.0, 0.03, 0.0]));
        assert_eq!(sk.problems, ["3D sketch: dimension D3 not read"]);
        let out = sketch_feature(&mut sk, 1, true)["sketch"].take();
        let params: Vec<_> = sk.params.iter().map(|p| (p["name"].as_str().unwrap(), p["expr"].as_str().unwrap().parse::<f64>().unwrap())).collect();
        assert_eq!(params, [("P_D1", 40.0), ("P_D2", 25.0)]);
        // the model edge a dimension is taken from stays where it is
        let fixed: Vec<_> = out["points"].as_array().unwrap().iter().filter(|p| p["fixed"] == true).map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(fixed, ["origin", "p5", "p6"]);
        // a point off the plane: no one plane takes them all
        b.extend(point(9, [0.04, 0.5, 0.0], 1, &[], true));
        assert!(hole_placement("P", 0, &read(&b, &Tags::default()), None).is_none());
    }

    #[test]
    fn free_points_and_lines_stay_in_model_space() {
        let b = [
            point(1, [0.01, 0.02, 0.03], 0, &[0], true), point(2, [0.01, 0.05, 0.03], 0, &[0], true),
            point(3, [-0.04, 0.01, 0.02], 1, &[], true), point(4, [0.3, 0.0, 0.1], 8, &[], true), point(NONE, [0.1; 3], 1, &[], true),
            line(1, 0, 1, false, false), plane(1, RIGHT),
            dim("D1", 0.04, &[(POINT, 2), (PLANE, 0)]), dim("D2", 0.03, &[(LINE, 0)]),
            relation(65, &[(LINE, 0)]), relation(9, &[(POINT, 0), (LINE, 0)]),
        ].concat();
        let tags = [(POINT as u32, "sgPointHandle".to_string())].into_iter().collect();
        let mut sk = drawn_sketch("S", 0, &read(&b, &tags), vec![]).unwrap();
        assert_eq!(sk.spatial_lines, vec![(0, [0.01, 0.02, 0.03], [0.01, 0.05, 0.03])]);
        assert_eq!(sk.spatial_points, vec![(2, [-0.04, 0.01, 0.02])]);
        assert!(sk.problems.is_empty());
        let out = sketch_feature(&mut sk, 1, true)["sketch"].take();
        assert_eq!(out["view"]["three_d"], true);
        let held = &out["wire_constraints"];
        assert_eq!((&held[0]["param"], &held[0]["plane"], &held[0]["reversed"], &held[0]["p"]["wire"]),
                   (&"S_D1".into(), &"yz".into(), &true.into(), &"q3".into()));
        assert_eq!(held[1]["a"], serde_json::json!({"wire": "w1", "index": 0}));
        assert_eq!(held[1]["b"], serde_json::json!({"wire": "w1", "index": 1}));
        // without the relations and dimensions nothing says the curve is a line
        let b = [point(1, [0.01, 0.02, 0.03], 0, &[0], true), point(2, [0.01, 0.05, 0.03], 0, &[0], true),
                 point(3, [0.0, 0.0, 0.01], 1, &[], true), line(1, 0, 1, false, false)].concat();
        let sk = drawn_sketch("S", 0, &read(&b, &Tags::default()), vec![]).unwrap();
        assert!(sk.spatial_lines.is_empty() && sk.problems[0].contains("unresolved"));
    }
}
