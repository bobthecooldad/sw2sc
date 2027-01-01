//! Sketch entities: points, curves, centres, construction lines, dimensions and relations
//! (port of `_read_sketch` and its helpers in `sw2sc/features.py`).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::bytes::Regex;

use super::planes::{finditer, utf16};
use super::{f64_at, find_in, u16_at, u32_at, Dim, Handle, Relation, Sketch, TOL};

/// Class tag (`0x8000 | number`) -> class name.
pub type Tags = HashMap<u32, String>;

pub fn class_tags(recs: &[crate::archive::Record]) -> Tags {
    let mut t = Tags::new();
    for r in recs.iter().filter(|r| r.new_class) {
        t.insert(0x8000 | (r.number - 1) as u32, r.cls.clone());
    }
    t
}

const LINE: &str = "sgLineHandle";
const ARC: &str = "sgArcHandle";
const ORIGIN_NAME: &[u8] = &[80, 0, 111, 0, 105, 0, 110, 0, 116, 0, 49, 0, 64, 0, 79, 0, 114, 0, 105, 0, 103, 0, 105, 0, 110, 0];

fn hypot(a: (f64, f64), c: (f64, f64)) -> f64 {
    (a.0 - c.0).hypot(a.1 - c.1)
}

/// The curves the sketch's region records name, as (kind, curve id): the closed shape
/// SolidWorks made. Each curve is written `<tag> <id> FF FF FF FF 00 00`, the tag being the
/// file's own number for `sgLineHandle` / `sgArcHandle`.
pub fn region_curves(b: &[u8], s: usize, e: usize, tags: &Tags) -> Vec<(String, u16)> {
    let mut out: Vec<(String, u16)> = Vec::new();
    let mut i = find_in(b, b"moSketchRegion_c", s, e);
    while let Some(at) = i {
        let j = at + b"moSketchRegion_c".len();
        let stop = match find_in(b, b"moSketchChain_c", j, e) {
            Some(x) if x > 0 => x,
            _ => e.min(j + 8192),
        };
        let words: Vec<u16> = (j..j.max(stop.saturating_sub(1))).step_by(2).map(|k| u16_at(b, k)).collect();
        for k in 0..words.len().saturating_sub(3) {
            if let Some(cls) = tags.get(&(words[k] as u32)) {
                if (cls == ARC || cls == LINE) && words[k + 1] < 4000 && words[k + 2] == 0xFFFF && words[k + 3] == 0xFFFF {
                    let item = ((if cls == ARC { "arc" } else { "line" }).to_string(), words[k + 1]);
                    if !out.contains(&item) {
                        out.push(item);
                    }
                }
            }
        }
        i = find_in(b, b"moSketchRegion_c", stop, e);
    }
    out
}

/// The curves a sketch's `moSketchChain_c` record names, in order: a `u16` count, then that many
/// `u32` segment numbers, the number before a curve record's id.
pub fn chain_points(b: &[u8], s: usize, e: usize) -> Vec<u32> {
    let mut out = Vec::new();
    let Some(i) = find_in(b, b"moSketchChain_c", s, e) else { return out };
    let j = i + b"moSketchChain_c".len();
    let n = u16_at(b, j) as usize;
    if !(0 < n && n < 4096) || j + 2 + 4 * n > b.len() {
        return out;
    }
    for k in 0..n {
        let pid = u32_at(b, j + 2 + 4 * k);
        if pid == 0xFFFF_FFFF {
            return out; // a count that ran past the record: nothing to trust
        }
        out.push(pid);
    }
    out
}

/// Points (u32 id, `FF FF 1F 00`, …, `1E 00`, x, y) and the curves each lies on (handles: class
/// tag or new-class header, u16 curve id, FF FF FF FF, 4 zero bytes). Where the numbering has
/// drifted, handle classes brought in inline here take the tags in order; `learned` carries such
/// tags from sketch to sketch.
pub fn read_sketch(b: &[u8], base: &Tags, sk: &mut Sketch, s: usize, e: usize, learned: Option<&mut Tags>, old: bool) {
    let mut trial: Tags = learned.as_deref().cloned().unwrap_or_default();
    let (tags2, listed) = read_sketch_once(b, base, sk, s, e, Some(&mut trial), &Tags::new(), old);
    // an arc tag whose two-point curves find no centre is the line class (see the Python)
    static FAIL: OnceLock<regex::Regex> = OnceLock::new();
    let re = FAIL.get_or_init(|| regex::Regex::new(r"^arc (\d+): no centre found \(ends \[\d+, \d+\]\)$").unwrap());
    let fails: HashSet<u16> = sk.problems.iter().filter_map(|p| re.captures(p).and_then(|c| c[1].parse().ok())).collect();
    if fails.len() >= 2 {
        for (t, cids) in &listed {
            if tags2.get(t).map(String::as_str) != Some(ARC)
                || !cids.keys().any(|c| fails.contains(c))
                || cids.values().any(|ps| ps.iter().collect::<HashSet<_>>().len() != 2)
            {
                continue;
            }
            let mut sk2 = Sketch::new(&sk.name, sk.offset);
            sk2.end = sk.end;
            sk2.diameter_names = sk.diameter_names.clone();
            sk2.shown = sk.shown.clone();
            sk2.shown_unit = sk.shown_unit;
            let mut trial2: Tags = learned.as_deref().cloned().unwrap_or_default();
            let force: Tags = [(*t, LINE.to_string())].into_iter().collect();
            read_sketch_once(b, base, &mut sk2, s, e, Some(&mut trial2), &force, old);
            let nc = |k: &Sketch| k.problems.iter().filter(|p| p.contains("no centre found")).count();
            if nc(&sk2) < nc(sk) && sk2.problems.len() < sk.problems.len() {
                *sk = sk2;
                trial = trial2;
            }
            break;
        }
    }
    super::splines::read(b, base, sk, s, e);
    if let Some(l) = learned {
        l.extend(trial);
    }
}

/// One reading of a sketch; `force` gives tags a class whatever the numbering says. Returns the
/// tags used and each tag's curves (tag -> curve id -> points).
#[allow(clippy::type_complexity)]
fn read_sketch_once(
    b: &[u8],
    base: &Tags,
    sk: &mut Sketch,
    s: usize,
    e: usize,
    mut learned: Option<&mut Tags>,
    force: &Tags,
    old: bool,
) -> (Tags, IndexMap<u32, IndexMap<u16, Vec<u32>>>) {
    sk.short_handles = short_handles(b, s, e);
    let mut tags = base.clone();
    if let Some(l) = learned.as_deref() {
        tags.extend(l.iter().map(|(k, v)| (*k, v.clone())));
    }
    tags.extend(force.iter().map(|(k, v)| (*k, v.clone())));
    let mut inline: Vec<String> = Vec::new();
    let mut unknown: IndexMap<(u32, u16), Vec<u32>> = IndexMap::new();
    let mut curves: IndexMap<(String, u16), Vec<u32>> = IndexMap::new();
    let mut plain: Vec<u32> = Vec::new();
    // every handle in a point's list: (tag or None, class brought in, curve id, point)
    let mut entries: Vec<(Option<u32>, Option<String>, u16, u32)> = Vec::new();
    let mut pts_order: Vec<u32> = Vec::new();
    let e2 = e.min(b.len());
    let mut from = s;
    // (files before about 2010 write `07` where later ones write `1F`)
    while let Some(i) = find_point_mark(b, from, e2) {
        from = i + 1;
        let Some(j) = find_in(b, &[0x1e, 0x00], i + 30, i + 80) else { continue };
        // the point's x, y follow `F0 3F 1E 00`; newer files put 8 zero bytes before the `1E 00`
        let ok = b.get(j.wrapping_sub(2)..j) == Some(&[0xf0, 0x3f][..])
            || (j >= 10 && b[j - 10..j - 8] == [0xf0, 0x3f] && b[j - 8..j] == [0u8; 8]);
        if j + 22 > b.len() || !ok || i < 4 {
            continue;
        }
        if curve_starts_at_30(b, j) {
            continue; // (its number can be a point's too: it is no second record of that point)
        }
        let pid = u32_at(b, i - 4);
        if pid == 0xFFFF_FFFF {
            continue; // positions of dimension text, not points
        }
        let (x, y) = (f64_at(b, j + 2), f64_at(b, j + 10));
        if !(x.abs() < 100.0 && y.abs() < 100.0) {
            continue;
        }
        sk.points.insert(pid, (x, y));
        if i + 18 <= b.len() {
            sk.point_flags.insert(pid, b[i + 17]);
        }
        // a point the user placed: kind 1 after its coordinates and state 4 in its header (curve
        // ends have kind 0; no hole was found at a free point only of another kind or state)
        if b[j + 18..j + 20] == [1, 0] && b[i + 37] == 4 && !sk.placed_points.contains(&pid) {
            sk.placed_points.push(pid);
        }
        let mut k = j + 18 + 4;
        let mut n_on = 0;
        pts_order.push(pid);
        for _ in 0..16 {
            let tag: Option<u32>;
            let cname: String;
            if b.get(k..k + 2) == Some(&[0xff, 0xff][..]) {
                let ln = u16_at(b, k + 4) as usize;
                cname = b.get(k + 6..(k + 6 + ln).min(b.len())).map_or(String::new(), |x| x.iter().map(|&c| c as char).collect());
                tag = None; // (a class brought in here: no tag)
                if cname.ends_with("Handle") && !inline.contains(&cname) {
                    inline.push(cname.clone());
                }
                k += 6 + ln;
            } else {
                if k + 2 > b.len() {
                    break;
                }
                let t = u16_at(b, k) as u32;
                if t & 0x8000 == 0 || t == 0xFFFF {
                    break;
                }
                tag = Some(t);
                cname = tags.get(&t).cloned().unwrap_or_default();
                k += 2;
            }
            let cid = u16_at(b, k);
            if b.get(k + 2..k + 6) != Some(&[0xff; 4][..]) {
                break;
            }
            entries.push((tag, if tag.is_none() { Some(cname.clone()) } else { None }, cid, pid));
            if cname == LINE || cname == ARC {
                curves.entry((cname, cid)).or_default().push(pid);
                n_on += 1;
            } else if let Some(t) = tag {
                unknown.entry((t, cid)).or_default().push(pid); // a handle whose class isn't known
            }
            k += if sk.short_handles { 6 } else { 10 };
        }
        if n_on == 0 {
            plain.push(pid);
        }
        // how many circles and arcs have it as their centre: before the `FE FF FF FF` that ends
        // the point's curves
        if let Some(m) = (k + 2..k + 8).find(|m| b.get(*m..*m + 4) == Some(&[0xfe, 0xff, 0xff, 0xff][..])) {
            sk.centre_of.insert(pid, u16_at(b, m - 2));
        }
    }
    // Handle tags of no known class: classes brought in inline here take them in order, the
    // earliest class the smallest tag. Checked: a line has two ends.
    let mut by_tag: IndexMap<u32, Vec<(u16, Vec<u32>)>> = IndexMap::new();
    for ((t, cid), ps) in &unknown {
        by_tag.entry(*t).or_default().push((*cid, ps.clone()));
    }
    // an unknown handle tag every curve of which lies on an ellipse through the sketch's points
    // (its centre and the ends of its axes) is an ellipse's: a class brought in inline in an
    // earlier sketch, its tag not known here. Before the circles: a whole ellipse, like a
    // circle, has one point listing it. One with a curve from an end of an axis to the other end
    // is a line's: the ellipse's axes, drawn as construction
    let half_axes = HalfAxes::new(if by_tag.is_empty() { None } else { Some(&sk.points) });
    let axis = |ps: &[u32]| {
        ps.len() == 2
            && fit_ellipse(&half_axes, ps).is_some_and(|(c, ..)| {
                let (a, b, m) = (sk.points[&ps[0]], sk.points[&ps[1]], sk.points[&c]);
                hypot(((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0), m) < TOL
            })
    };
    let ellipse_tags: Vec<u32> = by_tag
        .iter()
        .filter(|(_t, items)| items.iter().all(|(_c, ps)| fit_ellipse(&half_axes, &dedup(ps)).is_some()) && !items.iter().any(|(_c, ps)| axis(&dedup(ps))))
        .map(|(t, _)| *t)
        .collect();
    for t in ellipse_tags {
        by_tag.shift_remove(&t);
        tags.insert(t, "sgEllipseHandle".into());
    }
    let order: Vec<String> = inline.iter().filter(|c| *c == LINE || *c == ARC).cloned().collect();
    // The same where the numbering is off by a class or so: a tag it gives a class this sketch
    // brings in is no more certain than one it doesn't know.
    let curve_cls = |c: Option<&String>| c.is_some_and(|c| c == LINE || c == ARC);
    let mut listed: IndexMap<u32, IndexMap<u16, Vec<u32>>> = IndexMap::new();
    for (t, _c, cid, pid) in &entries {
        if let Some(t) = t {
            listed.entry(*t).or_default().entry(*cid).or_default().push(*pid);
        }
    }
    let learned_has = |t: &u32| learned.as_deref().is_some_and(|l| l.contains_key(t));
    let mut cand: Vec<u32> = listed
        .keys()
        .filter(|t| !learned_has(t) && !(curve_cls(tags.get(t)) && !order.contains(tags.get(t).unwrap())) && tags.get(t).map(String::as_str) != Some("sgEllipseHandle"))
        .copied()
        .collect();
    cand.sort();
    let distinct = |ps: &Vec<u32>| ps.iter().collect::<HashSet<_>>().len();
    if !order.is_empty()
        && cand.len() == order.len()
        && cand.iter().any(|t| curve_cls(tags.get(t)))
        && !cand.iter().zip(&order).any(|(t, c)| c == LINE && listed[t].values().any(|ps| distinct(ps) > 2))
    {
        let give: HashMap<u32, String> = cand.iter().copied().zip(order.iter().cloned()).collect();
        curves = IndexMap::new();
        for (t, c, cid, pid) in &entries {
            let nm = match t {
                None => c.clone().unwrap_or_default(),
                Some(t) => give.get(t).cloned().or_else(|| tags.get(t).cloned()).unwrap_or_default(),
            };
            if nm == LINE || nm == ARC {
                curves.entry((nm, *cid)).or_default().push(*pid);
            }
        }
        tags.extend(give);
        let on: HashSet<u32> = curves.values().flatten().copied().collect();
        plain = pts_order.iter().filter(|x| !on.contains(x)).copied().collect();
        by_tag = IndexMap::new();
    }
    if std::env::var_os("SW2SC_TRACE_SKETCH").is_some() {
        for (t, c, cid, pid) in &entries {
            let nm = c.clone().or_else(|| t.and_then(|t| tags.get(&t).cloned())).unwrap_or_default();
            eprintln!("sk {}: pt {pid} ({:.2},{:.2}) tag {:?} {nm} #{cid}", sk.name, sk.points[pid].0 * 1000.0, sk.points[pid].1 * 1000.0, t);
        }
    }
    let mut utags: Vec<u32> = by_tag.keys().copied().collect();
    utags.sort();
    // a class this sketch brings in that one of its known tags already names has its tag: an
    // unknown tag is another class's (a line's, where the arc class came in here and its tag
    // follows; given to the arcs it made one arc of an arc and the lines at its ends)
    let named: HashSet<&String> = entries.iter().filter_map(|(t, _c, _cid, _pid)| t.and_then(|t| tags.get(&t))).filter(|c| curve_cls(Some(c))).collect();
    let order: Vec<String> = order.iter().filter(|c| !named.contains(c)).cloned().collect();
    if !order.is_empty() && utags.len() == order.len() {
        let bad = utags.iter().zip(&order).any(|(t, c)| c == LINE && by_tag[t].iter().any(|(_c, ps)| distinct(ps) > 2));
        if !bad {
            for (t, cname) in utags.iter().zip(&order) {
                for (cid, ps) in &by_tag[t] {
                    curves.entry((cname.clone(), *cid)).or_default().extend(ps);
                }
                tags.insert(*t, cname.clone());
            }
            let on: HashSet<u32> = by_tag.values().flat_map(|items| items.iter().flat_map(|(_c, ps)| ps.iter().copied())).collect();
            plain.retain(|x| !on.contains(x));
            by_tag = IndexMap::new();
        }
    }
    // an unknown handle tag every curve of which has one point only is a circle's
    for (t, items) in &by_tag {
        if items.iter().all(|(_c, ps)| distinct(ps) == 1) {
            for (cid, ps) in items {
                let key = (ARC.to_string(), *cid);
                if !curves.contains_key(&key) {
                    curves.insert(key, ps.clone());
                    if let Some(pos) = plain.iter().position(|x| *x == ps[0]) {
                        plain.remove(pos);
                    }
                    tags.insert(*t, ARC.into());
                }
            }
        }
    }
    // an unknown handle tag every curve of which has two ends with a point of the sketch as far
    // from one as from the other, most ends shared with another curve (a line or one of its
    // own), is an arc's: a slot's ends, an arc slot, their class brought in inline in an earlier
    // sketch (its tag numbered as another class's here)
    let line_ends: Vec<u32> = curves.iter().filter(|((cn, _), _)| cn == LINE).flat_map(|(_, ps)| dedup(ps)).collect();
    let pts = sk.points.clone();
    let has_centre = |a: u32, c: u32| {
        pts.iter().any(|(q, xy)| *q != a && *q != c && (hypot(*xy, pts[&a]) - hypot(*xy, pts[&c])).abs() < TOL && hypot(*xy, pts[&a]) > TOL)
    };
    for (t, items) in &by_tag {
        if tags.get(t).is_some_and(|c| c == ARC) {
            continue;
        }
        let ends: Vec<u32> = line_ends.iter().copied().chain(items.iter().flat_map(|(_c, ps)| dedup(ps))).collect();
        let shared = |q: &u32| ends.iter().filter(|x| *x == q).count() >= 2;
        let all_ends: Vec<u32> = items.iter().flat_map(|(_c, ps)| dedup(ps)).collect();
        let arcs = items.iter().all(|(_c, ps)| {
            let v = dedup(ps);
            v.len() == 2 && has_centre(v[0], v[1])
        }) && 2 * all_ends.iter().filter(|q| shared(q)).count() >= all_ends.len();
        if arcs {
            for (cid, ps) in items {
                let key = (ARC.to_string(), *cid);
                if !curves.contains_key(&key) {
                    curves.insert(key, ps.clone());
                    plain.retain(|x| !ps.contains(x));
                }
            }
            tags.insert(*t, ARC.into());
        }
    }
    // an unknown handle tag, the only one left, most curves of which have two ends and none more,
    // most ends shared, in a sketch with no line read: a line's (its class brought in inline in
    // an earlier sketch, its tag numbered as nothing here; a line read with one end, a
    // centreline from a point the sketch names once, is left out below)
    let left: Vec<u32> = by_tag.keys().filter(|t| !tags.get(t).is_some_and(|c| c == ARC)).copied().collect();
    if left.len() == 1 && !curves.keys().any(|(cn, _)| cn == LINE) {
        let items = &by_tag[&left[0]];
        let all_ends: Vec<u32> = items.iter().flat_map(|(_c, ps)| dedup(ps)).collect();
        // (shared with another of its curves, or with an arc read: a rounded outline's sides)
        let read_ends: Vec<u32> = curves.values().flat_map(|ps| dedup(ps)).collect();
        let shared = |q: &u32| all_ends.iter().filter(|x| *x == q).count() >= 2 || read_ends.contains(q);
        let two =items.iter().filter(|(_c, ps)| distinct(ps) == 2).count();
        if items.iter().all(|(_c, ps)| (1..=2).contains(&distinct(ps))) && 2 * two > items.len() && 2 * all_ends.iter().filter(|q| shared(q)).count() >= all_ends.len() {
            for (cid, ps) in items {
                curves.entry((LINE.to_string(), *cid)).or_insert_with(|| ps.clone());
                plain.retain(|x| !ps.contains(x));
            }
            tags.insert(left[0], LINE.into());
        }
    }
    if let Some(l) = learned.as_deref_mut() {
        for (t, v) in &tags {
            if base.get(t) != Some(v) && v.ends_with("Handle") {
                l.insert(*t, v.clone());
            }
        }
    }
    sk.region = region_curves(b, s, e, &tags);
    sk.chain = chain_points(b, s, e);
    place_curves(sk, &curves, &plain, &drawn_straight(b, s, e));
    counted_centres(sk, &curves);
    let partial: IndexMap<u16, Vec<u32>> = sk_partial(&curves);
    // (in a sketch with a line read with one end, not before the lines are read and completed: a
    // record's point the handles don't give would make such a line whole, one SolidWorks left out)
    let defer = !old && sk.problems.iter().any(|p| is_one_end(p));
    let mut late: Vec<(u32, (f64, f64))> = Vec::new();
    // (and the points they add are left out where the handles' numbering is judged)
    let mut raw_added: HashSet<u32> = HashSet::new();
    // every located point record is the file's own: ones the curve reading didn't use are kept
    // too, so relations and dimensions can resolve operands that reference them (inert otherwise).
    // The record positions are also kept: a relation's point handle can be such a position.
    {
        let ents = entities(b, s, e);
        let mut first_pos: HashMap<u32, usize> = HashMap::new();
        let mut raw_ids: Vec<Option<u32>> = Vec::new();
        for x in &ents {
            if let Ent::P(pid, px, py, located) = x {
                let ok = *located && *pid != 0xFFFF_FFFF && !first_pos.contains_key(pid);
                first_pos.entry(*pid).or_insert(raw_ids.len());
                raw_ids.push(if ok { Some(*pid) } else { None });
                if ok && !sk.points.contains_key(pid) {
                    if defer {
                        late.push((*pid, (*px, *py)));
                    } else {
                        sk.points.insert(*pid, (*px, *py));
                        raw_added.insert(*pid);
                    }
                }
            }
        }
        sk.raw_point_ids = raw_ids;
        sk.unattached = unattached_points(b, s, e);
        // the curve records' own id space: relation handles sometimes number curves by these
        // cids rather than by the point handles' curve ids (measured on the samples)
        let mut srec_geom: HashMap<(String, u16), (u32, u32, Option<u32>)> = HashMap::new();
        for x in &ents {
            if let Ent::S(cid, a, c, _flag, tail) = x {
                if *cid == 0xFFFF_FFFF || *cid > 0xFFFF {
                    continue;
                }
                let (pa, pc) = (sk.raw_point_ids.get(*a as usize).copied().flatten(), sk.raw_point_ids.get(*c as usize).copied().flatten());
                let (Some(pa), Some(pc)) = (pa, pc) else { continue };
                if !sk.points.contains_key(&pa) || !sk.points.contains_key(&pc) {
                    continue;
                }
                if tail[1] == 0xFFFE {
                    let pk = sk.raw_point_ids.get(tail[0] as usize).copied().flatten();
                    let Some(pk) = pk else { continue };
                    if pk == pa || pk == pc || !sk.points.contains_key(&pk) {
                        continue;
                    }
                    let dd = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1);
                    let r = dd(sk.points[&pk], sk.points[&pa]);
                    if r < TOL || (dd(sk.points[&pk], sk.points[&pc]) - r).abs() > 1e-6 * r.max(1e-3) {
                        continue;
                    }
                    srec_geom.insert(("arc".to_string(), *cid as u16), (pa, pc, Some(pk)));
                } else if pa != pc {
                    srec_geom.insert(("line".to_string(), *cid as u16), (pa, pc, None));
                }
            }
        }
        sk.srec_geom = srec_geom;
        let on_edges = entities_on(b, s, e, true, None);
        sk.record_lines = record_lines(&on_edges, &sk.raw_point_ids, &sk.points);
        sk.record_circles = record_circles(&on_edges, &sk.raw_point_ids, &sk.points);
    }
    let (segs, shift) = read_segments(b, sk, s, e, &partial, old);
    let on_edges = entities_on(b, s, e, true, None);
    let mut on_ellipse: IndexMap<u16, Vec<u32>> = IndexMap::new();
    for (t, c, cid, pid) in &entries {
        let nm = c.clone().or_else(|| t.and_then(|t| tags.get(&t).cloned())).unwrap_or_default();
        if nm == "sgEllipseHandle" {
            on_ellipse.entry(*cid).or_default().push(*pid);
        }
    }
    read_ellipses(sk, &on_ellipse);
    curves_from_records(b, sk, s, e, &partial);
    let raw_points: Vec<(u32, f64, f64)> = entities(b, s, e).iter().filter_map(|x| {
        if let Ent::P(pid, x, y, true) = x {
            (*pid != 0xFFFF_FFFF).then_some((*pid, *x, *y))
        } else {
            None
        }
    }).collect();
    for &(pid, x, y) in &raw_points {
        if defer {
            late.push((pid, (x, y)));
        } else if !sk.points.contains_key(&pid) {
            sk.points.insert(pid, (x, y));
            raw_added.insert(pid);
        }
    }
    recover_closed_record_profile(b, sk, s, e);
    let mut seen = HashSet::new();
    let mut order = Vec::new();
    for &(pid, _, _) in &raw_points {
        if seen.insert(pid) {
            order.push(pid);
        }
    }
    for &pid in sk.points.keys() {
        if seen.insert(pid) {
            order.push(pid);
        }
    }
    sk.point_order = order;
    // a line read with one end only is left out and noted
    let (one_ended, rest): (Vec<String>, Vec<String>) = sk.problems.drain(..).partition(|x| is_one_end(x));
    sk.problems = rest;
    sk.dropped.extend(one_ended);
    tangent_centres(sk);
    alternative_centres(sk);
    let (has_text, texts) = super::sketch_text::read(b, &tags, s, e);
    sk.texts = texts;
    if has_text || (tags.values().any(|v| v == "sgTextHandle") && find_in(b, b"sgTextHandle", s, e).is_some()) {
        let detail = if sk.texts.is_empty() {
            "source contours could not be read"
        } else {
            "source contours read; placement and editable text remain unverified"
        };
        sk.problems.push(format!("sketch text: {detail}"));
    }
    read_dimensions(b, &tags, base, sk, s, e);
    sk.offset_entries = offset_entries(b, s, e);
    dimensioned_circles(sk);
    read_relations(b, &tags, sk, s, e);
    complete_one_ended(sk, &partial, &segs, shift);
    sk.handle_shift = handle_shift(sk, &raw_added);
    for (pid, at) in late {
        if !sk.points.contains_key(&pid) {
            sk.points.insert(pid, at);
            raw_added.insert(pid);
        }
    }
    sk.counts = whole_numbers(b, s, e);
    // a size under the name of a number of copies is what the name stood for earlier
    let counts = &sk.counts;
    sk.dims.retain(|d| !counts.contains_key(&d.name));
    current_dimensions(b, &tags, sk, s, e);
    shown_dimensions(b, &tags, sk, s, e);
    sk.origin_external = find_in(b, ORIGIN_NAME, s, e).is_some();
    recover_dimension_lines(sk);
    recover_dimension_circles(sk);
    recover_attachment_lines(b, sk, s, e);
    recover_symmetric_dimension_lines(sk);
    recover_relation_lines(b, sk, s, e);
    if sk.relations.iter().any(|r| r.kind == 9) && sk.relations.iter().any(|r|
        matches!(r.kind, 7 | 8) && r.groups.iter().flatten().any(|h|
            h.cls == "line" && (h.id > u16::MAX as u32 || !sk.curve_of.contains_key(&("line".into(), h.id as u16))))) {
        let mut flags = HashMap::new();
        for ent in entities(b, s, e) {
            if let Ent::S(id, _, _, flag, _) = ent {
                flags.entry(id).and_modify(|v| *v = None).or_insert(Some(flag));
            }
        }
        recover_relation_record_lines(sk, &flags);
    }
    recover_axis_operands(sk);
    centres_from_relations(sk);
    symmetric_points(sk);
    equal_circles(sk);
    recover_pattern_circles(sk, &curves);
    recorded_arc_centres(sk);
    construction_rounds(sk, &on_edges);
    // Construction curves can add a second claim on a centre, resolving a circle
    // whose record already names a different centre.
    recorded_arc_centres(sk);
    let used: HashSet<u32> = sk
        .lines
        .iter()
        .flat_map(|l| [l.0, l.1])
        .chain(sk.arcs.iter().flat_map(|a| [a.0, a.1, a.2]))
        .chain(sk.circles.iter().map(|c| c.0))
        .chain(sk.ellipses.iter().flat_map(|x| [x.0, x.1]))
        .chain(sk.conics.iter().flat_map(|x| [x.0, x.1, x.2]))
        .collect();
    sk.raw_only = raw_added.into_iter().filter(|p| !used.contains(p) && sk.points.contains_key(p)).collect();
    sk.ensure_implicit_origin();
    (tags, listed)
}

/// Projected model edges SolidWorks stored with a dimension's attachment (F-038): two
/// coordinate pairs exactly 24 bytes apart, in a region that holds the dimension's value at
/// least twice. Only geometry — whether a line is the dimension's target is decided by the
/// caller, on an exact distance match.
fn attachment_lines(b: &[u8], s: usize, e: usize, v: f64) -> Vec<((f64, f64), (f64, f64))> {
    if v == 0.0 {
        return Vec::new();
    }
    let needle = v.to_le_bytes();
    let mut hits = Vec::new();
    let mut i = s;
    while i + 8 <= e {
        match b[i..e - 8].windows(8).position(|w| w == needle) {
            Some(p) => {
                hits.push(i + p);
                i += p + 8;
            }
            None => break,
        }
    }
    if hits.len() < 2 {
        return Vec::new();
    }
    let lo = hits[0].saturating_sub(1200).max(s);
    let hi = (hits[hits.len() - 1] + 200).min(e);
    let f64_at = |o: usize| f64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let mut out = Vec::new();
    let mut o = lo;
    while o + 40 <= hi {
        let (x1, y1, x2, y2) = (f64_at(o), f64_at(o + 8), f64_at(o + 24), f64_at(o + 32));
        if [x1, y1, x2, y2].iter().all(|c| c.is_finite() && c.abs() < 10.0)
            && (x2 - x1).hypot(y2 - y1) > 1e-9
            && (x1.abs() > 1e-12 || y1.abs() > 1e-12)
        {
            out.push(((x1, y1), (x2, y2)));
        }
        o += 1;
    }
    out
}

/// A symmetric relation whose axis line names no line read can reference the sketch's own
/// X or Y axis — a built-in entity, not stored with the sketch's curves. The axis is taken only
/// when the relation's own points mirror in it exactly (and in only one of the two axes); it is
/// emitted as a construction line through the origin, its extent spanning the sketch (the
/// constraint targets the infinite axis; the segment's length changes nothing).
fn recover_axis_operands(sk: &mut Sketch) {
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    let rp = |sk: &Sketch, h: u32, mode: &str| -> Option<u32> {
        let pid = match mode {
            "offset" => h.checked_add(1),
            "direct" => Some(h),
            "position" => order.get(h as usize).copied(),
            "rawpos" => sk.raw_point_ids.get(h as usize).copied().flatten(),
            _ => h.checked_sub(1).and_then(|x| order.get(x as usize).copied()),
        }?;
        if sk.points.contains_key(&pid) { Some(pid) } else { None }
    };
    let rels = sk.relations.clone();
    for rel in &rels {
        if rel.kind != 11 {
            continue;
        }
        for g in &rel.groups {
            let lns: Vec<u32> = g.iter().filter(|h| h.cls == "line").map(|h| h.id).collect();
            let pts: Vec<u32> = g.iter().filter(|h| h.cls == "point").map(|h| h.id).collect();
            if lns.len() != 1 || pts.len() != 2 {
                continue;
            }
            let hid = lns[0];
            if [0i64, 1, -1].iter().any(|d| sk.curve_of.contains_key(&("line".to_string(), (hid as i64 + d) as u16))) {
                continue;
            }
            let mut axes: HashSet<&str> = HashSet::new();
            for mode in ["offset", "direct", "position", "position1", "rawpos"] {
                let (Some(a), Some(c)) = (rp(sk, pts[0], mode), rp(sk, pts[1], mode)) else { continue };
                if a == c {
                    continue;
                }
                let (pa, pb) = (sk.points[&a], sk.points[&c]);
                if (pa.1 + pb.1).abs() < 1e-9 && (pa.0 - pb.0).abs() < 1e-9 && (pa.0.abs() > 1e-9 || pa.1.abs() > 1e-9) {
                    axes.insert("x");
                }
                if (pa.0 + pb.0).abs() < 1e-9 && (pa.1 - pb.1).abs() < 1e-9 && (pa.0.abs() > 1e-9 || pa.1.abs() > 1e-9) {
                    axes.insert("y");
                }
            }
            if axes.len() != 1 {
                continue;
            }
            let axis = *axes.iter().next().unwrap();
            let span = sk.points.values().map(|v| v.0.abs().max(v.1.abs())).fold(0.0f64, f64::max) * 2.0 + 0.001;
            let ends = if axis == "x" { [(-span, 0.0), (span, 0.0)] } else { [(0.0, -span), (0.0, span)] };
            let mut ids = Vec::new();
            for xy in ends {
                let existing = sk.points.iter().find(|(_, v)| (**v).0.hypot(0.0) >= 0.0 && ((*v).0 - xy.0).hypot((*v).1 - xy.1) < 1e-12).map(|(q, _)| *q);
                match existing {
                    Some(q) => ids.push(q),
                    None => {
                        let nid = sk.points.keys().max().copied().unwrap_or(0) + 1;
                        sk.points.insert(nid, xy);
                        ids.push(nid);
                    }
                }
            }
            sk.lines.push((ids[0], ids[1]));
            let n = sk.lines.len() - 1;
            sk.construction.insert(n);
            sk.curve_of.insert(("line".to_string(), hid as u16), format!("l{}", n + 1));
        }
    }
}

/// A horizontal/vertical relation whose line handle names no line read can reference a line
/// only the sketch's curve records carry. The record's line is taken only when it is exactly
/// horizontal / vertical as the relation says — the relation is the file's own, so its geometry
/// corroborates the handle reading — and it is added as a construction line from the file's own
/// endpoints (an existing identical line is reused).
fn recover_relation_lines(b: &[u8], sk: &mut Sketch, s: usize, e: usize) {
    let mut want: HashMap<u32, HashSet<u32>> = HashMap::new();
    for rel in &sk.relations {
        if rel.kind != 4 && rel.kind != 5 {
            continue;
        }
        for g in &rel.groups {
            for h in g {
                if h.cls == "line"
                    && ![0i64, 1, -1].iter().any(|d| sk.curve_of.contains_key(&("line".to_string(), (h.id as i64 + d) as u16)))
                {
                    want.entry(h.id).or_default().insert(rel.kind);
                }
            }
        }
    }
    if want.is_empty() {
        return;
    }
    let ents = entities(b, s, e);
    let pts: Vec<(u32, f64, f64, bool)> = ents.iter().filter_map(|x| if let Ent::P(pid, px, py, l) = x { Some((*pid, *px, *py, *l)) } else { None }).collect();
    let mut first: HashMap<u32, usize> = HashMap::new();
    for (k, x) in pts.iter().enumerate() {
        first.entry(x.0).or_insert(k);
    }
    let pid_of = |k: usize| -> Option<u32> {
        let x = pts.get(k)?;
        if !x.3 || x.0 == 0xFFFF_FFFF || first[&x.0] != k {
            return None;
        }
        Some(x.0)
    };
    for x in &ents {
        if want.is_empty() {
            return;
        }
        let Ent::S(cid, a, c, _flag, tail) = x else { continue };
        if !want.contains_key(cid) || tail[1] == 0xFFFE {
            continue;
        }
        let (Some(pa), Some(pc)) = (pid_of(*a as usize), pid_of(*c as usize)) else { continue };
        if pa == pc || !sk.points.contains_key(&pa) || !sk.points.contains_key(&pc) {
            continue;
        }
        let ((x1, y1), (x2, y2)) = (sk.points[&pa], sk.points[&pc]);
        let horizontal = (y1 - y2).abs() < 1e-9;
        let vertical = (x1 - x2).abs() < 1e-9;
        let types = &want[cid];
        if !((types.contains(&4) && horizontal) || (types.contains(&5) && vertical)) {
            continue;
        }
        let existing = sk.lines.iter().position(|&(a2, c2)| (a2 == pa && c2 == pc) || (a2 == pc && c2 == pa));
        let n = match existing {
            Some(n) => n,
            None => {
                sk.lines.push((pa, pc));
                let n = sk.lines.len() - 1;
                sk.construction.insert(n);
                n
            }
        };
        sk.curve_of.insert(("line".to_string(), *cid as u16), format!("l{}", n + 1));
        want.remove(cid);
    }
}

/// Recover a stored construction line when independent relations corroborate its identity.
/// Segment records and curve handles have separate numbering. Infer the offset from at least
/// three distinct already read lines with identical endpoint IDs. Require a direction relation
/// and a point-on-line relation to an already read line. Leave ambiguous readings untouched.
fn recover_relation_record_lines(sk: &mut Sketch, flags: &HashMap<u32, Option<u16>>) {
    let pair = |a: u32, b: u32| if a < b { (a, b) } else { (b, a) };
    let records: HashMap<u16, (u32, u32)> = sk.srec_geom.iter().filter_map(|((kind, h), &(a, c, center))|
        if kind == "line" && center.is_none() { Some((*h, (a, c))) } else { None }).collect();
    let mut by_ends: HashMap<(u32, u32), Vec<u16>> = HashMap::new();
    for (&id, &(a, c)) in &records { by_ends.entry(pair(a, c)).or_default().push(id); }
    let mut known = HashMap::new();
    let mut offsets: Option<HashSet<i64>> = None;
    let mut distinct = HashSet::new();
    for ((kind, h), token) in &sk.curve_of {
        if kind != "line" || !token.starts_with('l') { continue; }
        let Some(n) = token[1..].parse::<usize>().ok().and_then(|n| n.checked_sub(1)) else { continue; };
        let Some(&(a, c)) = sk.lines.get(n) else { continue; };
        if !sk.points.contains_key(&a) || !sk.points.contains_key(&c) { continue; }
        known.insert(*h as u32, (a, c));
        let matches: HashSet<i64> = by_ends.get(&pair(a, c)).into_iter().flatten()
            .map(|&r| r as i64 - *h as i64).collect();
        if !matches.is_empty() {
            distinct.insert(pair(a, c));
            offsets = Some(match offsets {
                None => matches,
                Some(old) => old.intersection(&matches).copied().collect(),
            });
        }
    }
    let Some(offsets) = offsets else { return; };
    if distinct.len() < 3 || offsets.len() != 1 { return; }
    let delta = *offsets.iter().next().unwrap();
    let order: Vec<u32> = if sk.point_order.is_empty() { sk.points.keys().copied().collect() } else { sk.point_order.clone() };
    let groups: Vec<(u32, Vec<Handle>)> = sk.relations.iter().flat_map(|r|
        r.groups.iter().map(move |g| (r.kind, g.clone()))).collect();
    let mut targets: Vec<u32> = groups.iter().filter(|(t, _)| matches!(t, 7 | 8))
        .flat_map(|(_, g)| g.iter()).filter(|h| h.cls == "line" && !known.contains_key(&h.id))
        .map(|h| h.id).collect();
    targets.sort_unstable();
    targets.dedup();
    let direction = |points: &IndexMap<u32, (f64, f64)>, (a, c): (u32, u32)| {
        let (a, c) = (points[&a], points[&c]);
        (c.0 - a.0, c.1 - a.1)
    };
    let on_line = |points: &IndexMap<u32, (f64, f64)>, p: (f64, f64), ends: (u32, u32)| {
        let a = points[&ends.0];
        let u = direction(points, ends);
        let len = u.0.hypot(u.1);
        len >= 1e-12 && ((p.0 - a.0) * u.1 - (p.1 - a.1) * u.0).abs() <= TOL * len
    };
    for h in targets {
        if h > u16::MAX as u32 || sk.curve_of.contains_key(&("line".into(), h as u16)) { continue; }
        let r = h as i64 + delta;
        if !(0..=u16::MAX as i64).contains(&r) || flags.get(&(r as u32)) != Some(&Some(0)) { continue; }
        let Some(&ends) = records.get(&(r as u16)) else { continue; };
        if !sk.points.contains_key(&ends.0) || !sk.points.contains_key(&ends.1) { continue; }
        let u = direction(&sk.points, ends);
        let lu = u.0.hypot(u.1);
        if lu < 1e-12 || sk.dims.iter().any(|d| d.handles.iter().any(|x| x.cls == LINE && x.id == h)) { continue; }
        let (mut valid, mut incidence, mut angular) = (true, false, false);
        for (t, g) in groups.iter().filter(|(_, g)| g.iter().any(|x| x.cls == "line" && x.id == h)) {
            let others: Vec<&Handle> = g.iter().filter(|x| !(x.cls == "line" && x.id == h)).collect();
            if g.len() != 2 || others.len() != 1 { valid = false; break; }
            let other = others[0];
            if matches!(t, 7 | 8) && other.cls == "line" && known.contains_key(&other.id) {
                let v = direction(&sk.points, known[&other.id]);
                let scale = lu * v.0.hypot(v.1);
                let residual = if *t == 7 { u.0 * v.1 - u.1 * v.0 } else { u.0 * v.0 + u.1 * v.1 };
                if scale < 1e-24 || residual.abs() > TOL * scale { valid = false; break; }
                angular = true;
            } else if *t == 9 && other.cls == "point" {
                let p = other.id;
                let anchors: Vec<(u32, u32)> = groups.iter().filter(|(k, grp)| *k == 9 && grp.len() == 2
                    && grp.iter().any(|x| x.cls == "point" && x.id == p))
                    .flat_map(|(_, grp)| grp.iter()).filter(|x| x.cls == "line")
                    .filter_map(|x| known.get(&x.id).copied()).collect();
                let mut ids: HashSet<u32> = [p, p.saturating_add(1).saturating_add(sk.handle_shift)].into();
                let n = p as usize;
                if n < order.len() { ids.insert(order[n]); }
                if n > 0 && n <= order.len() { ids.insert(order[n - 1]); }
                if let Some(Some(id)) = sk.raw_point_ids.get(n) { ids.insert(*id); }
                let candidates: Vec<(f64, f64)> = ids.iter().filter_map(|id| sk.points.get(id).copied())
                    .filter(|p| anchors.iter().all(|a| on_line(&sk.points, *p, *a))).collect();
                if anchors.is_empty() || candidates.is_empty() || !candidates.iter().all(|p| on_line(&sk.points, *p, ends)) {
                    valid = false; break;
                }
                incidence = true;
            } else { valid = false; break; }
        }
        if !(valid && incidence && angular) { continue; }
        let n = sk.lines.iter().enumerate().find(|(i, &(a, c))|
            sk.construction.contains(i) && pair(a, c) == pair(ends.0, ends.1)).map(|(i, _)| i);
        let n = match n {
            Some(n) => n,
            None => {
                sk.lines.push(ends);
                let n = sk.lines.len() - 1;
                sk.construction.insert(n);
                n
            }
        };
        sk.curve_of.insert(("line".into(), h as u16), format!("l{}", n + 1));
    }
}

#[cfg(test)]
mod relation_record_line_tests {
    use super::*;

    fn fixture() -> (Sketch, HashMap<u32, Option<u16>>) {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.004, -0.01)), (2, (0.004, 0.01)), (3, (0.002, 0.0)),
            (4, (0.008, 0.0)), (5, (0.0, 0.005)), (6, (0.01, 0.005)),
            (7, (0.0, 0.0)), (8, (0.0, 0.01)), (9, (0.003, 0.001)), (10, (0.004, 0.0))]);
        sk.lines = vec![(1, 2), (5, 6), (7, 8)];
        sk.construction.extend([0, 1, 2]);
        sk.curve_of.extend([(("line".into(), 0), "l1".into()), (("line".into(), 5), "l2".into()),
            (("line".into(), 7), "l3".into())]);
        sk.srec_geom.extend([(("line".into(), 1), (1, 2, None)), (("line".into(), 3), (3, 4, None)),
            (("line".into(), 6), (5, 6, None)), (("line".into(), 8), (7, 8, None))]);
        let line = |id| Handle { cls: "line".into(), id };
        let point = |id| Handle { cls: "point".into(), id };
        sk.relations = vec![Relation { kind: 9, groups: vec![vec![line(2), point(9)]] },
            Relation { kind: 9, groups: vec![vec![line(0), point(9)]] },
            Relation { kind: 7, groups: vec![vec![line(2), line(5)]] }];
        (sk, [(1, Some(0)), (3, Some(0)), (6, Some(0)), (8, Some(0))].into())
    }

    #[test]
    fn recovers_only_corroborated_construction_record() {
        let (mut sk, flags) = fixture();
        recover_relation_record_lines(&mut sk, &flags);
        assert_eq!(sk.lines, [(1, 2), (5, 6), (7, 8), (3, 4)]);
        assert!(sk.construction.contains(&3));
        assert_eq!(sk.curve_of.get(&("line".into(), 2)).map(String::as_str), Some("l4"));
    }

    #[test]
    fn rejects_incomplete_or_contradictory_evidence() {
        for change in 0..9 {
            let (mut sk, mut flags) = fixture();
            match change {
                0 => { sk.srec_geom.remove(&("line".into(), 3)); },
                1 => { flags.insert(3, Some(1)); },
                2 => { sk.points.insert(4, (0.008, 0.002)); },
                3 => { sk.points.insert(10, (0.004, 0.002)); },
                4 => { sk.raw_point_ids = vec![None; 10]; sk.raw_point_ids[9] = Some(1); },
                5 => { sk.srec_geom.insert(("line".into(), 8), (5, 6, None)); },
                6 => { sk.relations.remove(1); },
                7 => { sk.dims.push(Dim { name: "D".into(), cls: "sgLLDist".into(), value: 0.01,
                    handles: vec![Handle { cls: LINE.into(), id: 2 }] }); },
                8 => { sk.relations.push(Relation { kind: 32, groups: vec![vec![
                    Handle { cls: "line".into(), id: 2 }, Handle { cls: "line".into(), id: 0 }]] }); },
                _ => unreachable!(),
            }
            recover_relation_record_lines(&mut sk, &flags);
            assert_eq!(sk.lines, [(1, 2), (5, 6), (7, 8)], "case {change}");
            assert!(!sk.curve_of.contains_key(&("line".into(), 2)), "case {change}");
        }
    }
}

/// Link the stored endpoints, preserving an existing edge's construction status.
fn link_attachment_line(sk: &mut Sketch, handle: u16, line: ((f64, f64), (f64, f64))) {
    let mut ids = Vec::new();
    for xy in [line.0, line.1] {
        let existing = sk.points.iter().find(|(_, p)| hypot(**p, xy) < 1e-12).map(|(q, _)| *q);
        match existing {
            Some(q) => ids.push(q),
            None => {
                let nid = sk.points.keys().max().copied().unwrap_or(0) + 1;
                sk.points.insert(nid, xy);
                ids.push(nid);
            }
        }
    }
    let n = match sk.lines.iter().position(|l| (l.0 == ids[0] && l.1 == ids[1]) || (l.0 == ids[1] && l.1 == ids[0])) {
        Some(n) => n,
        None => {
            sk.lines.push((ids[0], ids[1]));
            let n = sk.lines.len() - 1;
            sk.construction.insert(n);
            n
        }
    };
    sk.curve_of.insert(("line".to_string(), handle), format!("l{}", n + 1));
}

// A point-line dimension may name a projected edge absent from the sketch's
// curve records. Accept its stored attachment only when the raw point record
// and all other plausible point numberings identify one line and one point.
fn recover_point_line_attachments(b: &[u8], sk: &mut Sketch, s: usize, e: usize) {
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    for d in sk.dims.clone().iter() {
        if d.cls != "sgPntLineDist" || d.handles.len() != 2 || !d.value.is_finite() || d.value <= 1e-9 { continue; }
        let (Some(point), Some(line)) = (d.handles.iter().find(|h| h.cls == "sgPointHandle"),
                                          d.handles.iter().find(|h| h.cls == LINE)) else { continue; };
        let Ok(lh) = u16::try_from(line.id) else { continue; };
        let key = ("line".to_string(), lh);
        if sk.curve_of.contains_key(&key) || sk.srec_geom.contains_key(&key) { continue; }
        let Some(anchor) = sk.raw_point_ids.get(point.id as usize).copied().flatten().and_then(|id| sk.points.get(&id).copied()) else { continue; };
        if !anchor.0.is_finite() || !anchor.1.is_finite() { continue; }
        let h = point.id;
        let ids = [Some(h), h.checked_add(1).and_then(|n| n.checked_add(sk.handle_shift)),
                   order.get(h as usize).copied(), h.checked_sub(1).and_then(|n| order.get(n as usize).copied())];
        let mut alternatives: Vec<(f64, f64)> = ids.into_iter().flatten().filter_map(|id| {
            sk.points.get(&id).copied().or_else(|| if id == 0 { Some((0.0, 0.0)) } else { None })
        }).collect();
        if h == 0 { alternatives.push((0.0, 0.0)); }
        let mut candidates: Vec<((f64, f64), (f64, f64))> = Vec::new();
        let mut ambiguous = false;
        for line in attachment_lines(b, s, e, d.value) {
            let (a, c) = line;
            let (dx, dy) = (c.0 - a.0, c.1 - a.1);
            let length = dx.hypot(dy);
            let distance = |p: (f64, f64)| ((p.0 - a.0) * dy - (p.1 - a.1) * dx).abs() / length;
            if alternatives.iter().any(|&p| hypot(p, anchor) >= 1e-12 && (distance(p) - d.value).abs() < 1e-9) {
                ambiguous = true;
            }
            if (distance(anchor) - d.value).abs() < 1e-9 && !candidates.iter().any(|&(p, q)|
                (hypot(p, a) < 1e-12 && hypot(q, c) < 1e-12) || (hypot(p, c) < 1e-12 && hypot(q, a) < 1e-12)) {
                candidates.push(line);
            }
        }
        if !ambiguous && candidates.len() == 1 { link_attachment_line(sk, lh, candidates[0]); }
    }
}

/// Recover a missing line from a unique stored attachment at the measured distance.
fn recover_attachment_lines(b: &[u8], sk: &mut Sketch, s: usize, e: usize) {
    let dims = sk.dims.clone();
    for d in &dims {
        if d.cls != "sgLLDist" {
            continue;
        }
        let lhs: Vec<u16> = d.handles.iter().filter(|h| h.cls == "sgLineHandle").map(|h| h.id as u16).collect();
        if lhs.len() != 2 {
            continue;
        }
        let resolved: Vec<Option<String>> = lhs.iter().map(|h| sk.curve_of.get(&("line".to_string(), *h)).cloned()).collect();
        let missing: Vec<u16> = lhs.iter().zip(&resolved).filter(|(_, c)| c.is_none()).map(|(h, _)| *h).collect();
        let got: Vec<&String> = resolved.iter().flatten().collect();
        if missing.len() != 1 || got.len() != 1 || !got[0].starts_with('l') {
            continue;
        }
        let Some(&(a, bb)) = got[0][1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) else { continue };
        let (pa, pb) = (sk.points[&a], sk.points[&bb]);
        let u = (pb.0 - pa.0, pb.1 - pa.1);
        let lu = u.0.hypot(u.1);
        if lu < 1e-12 {
            continue;
        }
        let mut cands: Vec<((f64, f64), (f64, f64))> = Vec::new();
        for line in attachment_lines(b, s, e, d.value) {
            let ((x1, y1), (x2, y2)) = line;
            let w = (x2 - x1, y2 - y1);
            let lw = w.0.hypot(w.1);
            if lw < 1e-12 || (u.0 * w.1 - u.1 * w.0).abs() > 1e-9 * lu * lw {
                continue;
            }
            let dists = [(pa, w), (pb, w)].map(|(p, w)| ((p.0 - x1) * w.1 - (p.1 - y1) * w.0).abs() / lw);
            if dists.iter().all(|dist| (dist - d.value.abs()).abs() < 1e-9) && !cands.contains(&line) {
                cands.push(line);
            }
        }
        if cands.len() != 1 {
            continue;
        }
        link_attachment_line(sk, missing[0], cands[0]);
    }
    recover_point_line_attachments(b, sk, s, e);
}

/// Two circles an equal relation (14) ties whose radii, as read, differ: the one whose point has
/// another point of the sketch (no other circle's centre) at the other's radius, where the other
/// has none at its radius, takes that point as its centre. Two holes at the ends of a centre line
/// read with the second's centre a point numbered after its own (26.9 mm where both are 6.5).
fn equal_circles(sk: &mut Sketch) {
    const EPS: f64 = 1e-9;
    let p = sk.points.clone();
    let circle_of = |id: u32| -> Option<usize> { sk.curve_of.get(&("arc".to_string(), id as u16)).and_then(|c| c.strip_prefix('c')).and_then(|n| n.parse::<usize>().ok()).map(|n| n - 1) };
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for r in sk.relations.iter().filter(|r| r.kind == 14) {
        let arcs: Vec<usize> = r.groups.iter().flatten().filter(|h| h.cls == "arc").filter_map(|h| circle_of(h.id)).collect();
        if arcs.len() == 2 && arcs[0] != arcs[1] {
            pairs.push((arcs[0], arcs[1]));
        }
    }
    let on_line: HashSet<u32> = sk.lines.iter().flat_map(|l| [l.0, l.1]).collect();
    for (a, b) in pairs {
        let ((ca, ra), (cb, rb)) = (sk.circles[a], sk.circles[b]);
        if (ra - rb).abs() < EPS || !p.contains_key(&ca) || !p.contains_key(&cb) {
            continue;
        }
        let centres: HashSet<u32> = sk.circles.iter().map(|c| c.0).chain(sk.arcs.iter().map(|a| a.2)).collect();
        // circle (c, r) moved to radius `to`: through a point of it, the points at `to` from there
        let moved = |c: u32, r: f64, to: f64| -> Option<u32> {
            let through: Vec<u32> = p.keys().copied().filter(|q| *q != c && (hypot(p[q], p[&c]) - r).abs() < EPS).collect();
            let mut hits: Vec<u32> = Vec::new();
            for t in &through {
                hits.extend(p.keys().copied().filter(|q| q != t && !centres.contains(q) && (hypot(p[q], p[t]) - to).abs() < EPS));
            }
            hits.sort_by_key(|q| (on_line.contains(q), *q));
            hits.dedup();
            // (points at one place count as one)
            let first = *hits.first()?;
            hits.iter().all(|q| hypot(p[q], p[&first]) < EPS).then_some(first)
        };
        match (moved(ca, ra, rb), moved(cb, rb, ra)) {
            (Some(n), None) => sk.circles[a] = (n, rb),
            (None, Some(n)) => sk.circles[b] = (n, ra),
            _ => {}
        }
    }
}

/// Handle h names point h + 1 (handle 0 the origin, point 1); in some sketches the points are
/// numbered one later (no point 1 at the origin, the origin's point 2). Shifted only where the
/// point-to-point dimensions then measure what they say and don't as read.
fn handle_shift(sk: &Sketch, raw: &HashSet<u32>) -> u32 {
    let fits = |shift: u32| -> usize {
        sk.dims
            .iter()
            .filter(|d| ["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"].contains(&d.cls.as_str()))
            .filter(|d| {
                let ps: Vec<(f64, f64)> = d.handles.iter().filter(|h| h.cls == "sgPointHandle").filter(|h| !raw.contains(&(h.id + 1 + shift))).filter_map(|h| sk.points.get(&(h.id + 1 + shift)).copied()).collect();
                if ps.len() != 2 {
                    return false;
                }
                let (dx, dy) = ((ps[1].0 - ps[0].0).abs(), (ps[1].1 - ps[0].1).abs());
                let want = match d.cls.as_str() {
                    "sgPntPntHorDist" => dx,
                    "sgPntPntVertDist" => dy,
                    _ => dx.hypot(dy),
                };
                (want - d.value).abs() < 1e-9 || (d.cls == "sgPntPntDist" && ((dx - d.value).abs() < 1e-9 || (dy - d.value).abs() < 1e-9))
            })
            .count()
    };
    let (as_read, shifted) = (fits(0), fits(1));
    if shifted > as_read && !sk.points.get(&1).is_some_and(|(u, v)| u.abs() < 1e-12 && v.abs() < 1e-12) {
        1
    } else {
        0
    }
}

/// A half-axis an ellipse about some centre could have: its end, length and unit direction.
type HalfAxis = (u32, f64, (f64, f64));

/// The possible half-axes of each centre in a sketch: the points that have another opposite them.
/// Each centre is worked out once.
///
/// Every pair of a centre and a point is looked at, so a sketch of thousands of points (an outline
/// drawn as short lines) needs the look to be cheap: places are whole numbers of TOL, and the place
/// opposite a point is looked up among those at or next to a point. Only points that pass are
/// measured.
struct HalfAxes<'a> {
    points: Option<&'a IndexMap<u32, (f64, f64)>>,
    /// each point with its place, in the sketch's order
    places: Vec<(u32, (f64, f64), (i64, i64))>,
    /// the points at or next to a place
    cells: HashMap<(i64, i64), Vec<u32>>,
    known: std::cell::RefCell<HashMap<u32, std::rc::Rc<Vec<HalfAxis>>>>,
}

impl<'a> HalfAxes<'a> {
    fn new(points: Option<&'a IndexMap<u32, (f64, f64)>>) -> Self {
        let mut places = Vec::new();
        let mut cells: HashMap<(i64, i64), Vec<u32>> = HashMap::new();
        for (&q, &p) in points.into_iter().flatten() {
            if !p.0.is_finite() || !p.1.is_finite() {
                continue;
            }
            let k = Self::place(p);
            places.push((q, p, k));
            // the rounding of a centre (twice), a point and its opposite add up to 2, the tolerance to 3
            for i in -3..=3 {
                for j in -3..=3 {
                    cells.entry((k.0.saturating_add(i), k.1.saturating_add(j))).or_default().push(q);
                }
            }
        }
        HalfAxes { points, places, cells, known: Default::default() }
    }

    fn place(p: (f64, f64)) -> (i64, i64) {
        ((p.0 / TOL).round() as i64, (p.1 / TOL).round() as i64)
    }

    fn of(&self, c: u32, cp: (f64, f64)) -> std::rc::Rc<Vec<HalfAxis>> {
        if let Some(h) = self.known.borrow().get(&c) {
            return h.clone();
        }
        let near = |a: (f64, f64), b: (f64, f64)| hypot(a, b) < TOL;
        let mut halves: Vec<HalfAxis> = Vec::new();
        if let (Some(p), true) = (self.points, cp.0.is_finite() && cp.1.is_finite()) {
            let k = Self::place(cp);
            let twice = (k.0.saturating_mul(2), k.1.saturating_mul(2));
            for &(a, ap, ka) in &self.places {
                let Some(others) = self.cells.get(&(twice.0.saturating_sub(ka.0), twice.1.saturating_sub(ka.1))) else { continue };
                let opp = (2.0 * cp.0 - ap.0, 2.0 * cp.1 - ap.1);
                if !others.iter().any(|&o| o != a && near(p[&o], opp)) {
                    continue;
                }
                let r = hypot(ap, cp);
                if a == c || r < 1e3 * TOL || halves.iter().any(|h| (h.1 - r).abs() < TOL && near((cp.0 + h.2 .0 * r, cp.1 + h.2 .1 * r), ap)) {
                    continue;
                }
                halves.push((a, r, ((ap.0 - cp.0) / r, (ap.1 - cp.1) / r)));
            }
        }
        let halves = std::rc::Rc::new(halves);
        self.known.borrow_mut().insert(c, halves.clone());
        halves
    }
}

/// The ellipse the points listing an ellipse's handle lie on: (centre, end of the major axis,
/// minor radius, unit direction of the major axis). Only those points list the handle (one on a
/// whole ellipse, its two ends on a part of one); its centre and the four ends of its axes are
/// points of their own that list nothing (the ellipse's record names them, but its layout isn't
/// decoded). So the ellipse is a centre with two pairs of points opposite each other across it,
/// at right angles, through the points that list it.
fn fit_ellipse(half_axes: &HalfAxes, on: &[u32]) -> Option<(u32, u32, f64, (f64, f64))> {
    let p = half_axes.points?;
    if on.is_empty() || on.len() > 2 || on.iter().any(|q| !p.contains_key(q)) {
        return None;
    }
    for (&c, &cp) in p {
        let halves = half_axes.of(c, cp);
        for (i, h1) in halves.iter().enumerate() {
            for h2 in &halves[i + 1..] {
                let dot = h1.2 .0 * h2.2 .0 + h1.2 .1 * h2.2 .1;
                if dot.abs() > 1e-6 || (h1.1 - h2.1).abs() < 1e3 * TOL {
                    continue;
                }
                let (maj, min) = if h1.1 > h2.1 { (h1, h2) } else { (h2, h1) };
                let fits = on.iter().all(|q| {
                    let (dx, dy) = (p[q].0 - cp.0, p[q].1 - cp.1);
                    let (u, v) = (dx * maj.2 .0 + dy * maj.2 .1, dx * min.2 .0 + dy * min.2 .1);
                    ((u / maj.1).powi(2) + (v / min.1).powi(2) - 1.0).abs() < 1e-6
                });
                if fits {
                    return Some((c, maj.0, min.1, maj.2));
                }
            }
        }
    }
    None
}

/// Ellipses and parts of ellipses. A whole one becomes the sketch's ellipse; a part, the conic
/// pieces SolidCraft keeps a trimmed ellipse as (each a quarter turn at most, its apex where the
/// tangents at its ends meet), running the shorter way from one end to the other, as an arc
/// with nothing to say otherwise does. A line along one of an ellipse's axes, through its centre,
/// is that axis: construction, as SolidWorks draws it. One that doesn't fit is a problem, so the
/// part keeps its solid rather than a sketch with a gap in its outline.
fn read_ellipses(sk: &mut Sketch, on: &IndexMap<u16, Vec<u32>>) {
    use std::f64::consts::PI;
    let p = sk.points.clone();
    let near = |a: (f64, f64), b: (f64, f64)| hypot(a, b) < TOL;
    let half_axes = HalfAxes::new(if on.is_empty() { None } else { Some(&p) });
    for (cid, ps) in on {
        let ps: Vec<u32> = dedup(ps);
        let Some((c, m, r, dir)) = fit_ellipse(&half_axes, &ps) else {
            sk.problems.push(format!("ellipse {cid}: not read ({} points on it; its centre and axes not found)", ps.len()));
            continue;
        };
        let cp = p[&c];
        let a = hypot(p[&m], cp);
        let at = |t: f64| (cp.0 + a * t.cos() * dir.0 - r * t.sin() * dir.1, cp.1 + a * t.cos() * dir.1 + r * t.sin() * dir.0);
        let param = |q: (f64, f64)| {
            let (dx, dy) = (q.0 - cp.0, q.1 - cp.1);
            ((dx * -dir.1 + dy * dir.0) / r).atan2((dx * dir.0 + dy * dir.1) / a)
        };
        if ps.len() == 1 {
            sk.ellipses.push((c, m, r));
        } else {
            let (t0, t1) = (param(p[&ps[0]]), param(p[&ps[1]]));
            let mut sweep = (t1 - t0).rem_euclid(2.0 * PI);
            let (mut start, mut end, mut ts) = (ps[0], ps[1], t0);
            if sweep > PI {
                (start, end, ts) = (ps[1], ps[0], t1);
                sweep = 2.0 * PI - sweep;
            }
            let n = (sweep / (PI / 2.0) - 1e-9).ceil().max(1.0) as usize;
            let step = sweep / n as f64;
            let mut from = start;
            for k in 0..n {
                let tb = ts + step * (k + 1) as f64;
                let to = if k + 1 == n {
                    end
                } else {
                    let id = 20_000_000 + sk.points.len() as u32;
                    sk.points.insert(id, at(tb));
                    id
                };
                let tm = tb - step / 2.0;
                let w = (step / 2.0).cos();
                let apex = 20_000_000 + sk.points.len() as u32;
                let mp = at(tm);
                sk.points.insert(apex, (cp.0 + (mp.0 - cp.0) / w, cp.1 + (mp.1 - cp.1) / w));
                sk.conics.push((from, to, apex, w / (1.0 + w)));
                from = to;
            }
        }
        for (n, &(la, lb)) in sk.lines.iter().enumerate() {
            let mid = ((p[&la].0 + p[&lb].0) / 2.0, (p[&la].1 + p[&lb].1) / 2.0);
            let d = (p[&lb].0 - p[&la].0, p[&lb].1 - p[&la].1);
            let l = d.0.hypot(d.1);
            let cos = if l > TOL { (d.0 * dir.0 + d.1 * dir.1).abs() / l } else { 0.5 };
            if near(mid, cp) && (cos > 1.0 - 1e-9 || cos < 1e-9) && !(ps.len() == 2 && closes_part(sk, (la, lb), (ps[0], ps[1]))) {
                sk.construction.insert(n);
            }
        }
    }
}

/// Whether a line across a part of an ellipse is what closes it, though it lies on an axis: the
/// file's curve records give it as drawn, it joins the part's two ends, and nothing else does.
fn closes_part(sk: &Sketch, line: (u32, u32), ends: (u32, u32)) -> bool {
    let same = |a: u32, b: u32| (a, b) == ends || (b, a) == ends;
    let drawn = sk.record_lines.iter().flatten().any(|&(a, c, edge, axis)| !edge && !axis && same(a, c));
    let elsewhere = |p: u32| {
        sk.lines.iter().enumerate().any(|(i, &(a, c))| !sk.construction.contains(&i) && !same(a, c) && (a == p || c == p))
            || sk.arcs.iter().any(|a| a.0 == p || a.1 == p)
    };
    same(line.0, line.1) && drawn && !elsewhere(ends.0) && !elsewhere(ends.1)
}

/// A line read with one end only gets as its other end a point on no curve, where just one fits:
/// first along a horizontal (4) or vertical (5) relation on the line (the one the file flags, where
/// several lie on it), then, for a line with neither, the one such point the file flags that is
/// left. A sheet's profile read with its first and last line one-ended (the ends of an open chain
/// are kept apart from the lines).
fn complete_one_ended(sk: &mut Sketch, partial: &IndexMap<u16, Vec<u32>>, segs: &[(u32, u32, u32, u16)], shift: u32) {
    const EPS: f64 = 1e-7;
    let mut open: Vec<(u16, u32)> = partial
        .iter()
        // (not one a segment record already gave, nor one a record one id on calls construction
        // where the records run one ahead: a centreline from a point)
        .filter(|(cid, ps)| ps.len() == 1 && sk.dropped.contains(&format!("line {cid} has 1 end points")) && !sk.curve_of.contains_key(&("line".to_string(), **cid)))
        .filter(|(cid, _)| shift == 0 || !segs.iter().any(|x| x.0 == **cid as u32 + shift && x.3 == 0))
        .map(|(cid, ps)| (*cid, ps[0]))
        .collect();
    if open.is_empty() {
        return;
    }
    let busy = |sk: &Sketch| -> HashSet<u32> {
        let mut b: HashSet<u32> = sk.lines.iter().flat_map(|l| [l.0, l.1]).collect();
        b.extend(sk.arcs.iter().flat_map(|a| [a.0, a.1, a.2]));
        b.extend(sk.circles.iter().map(|c| c.0));
        b.extend(sk.ellipses.iter().flat_map(|x| [x.0, x.1]));
        b.extend(sk.conics.iter().flat_map(|x| [x.0, x.1, x.2]));
        b
    };
    // 4 horizontal, 5 vertical, as the file has them on the line
    let way = |sk: &Sketch, cid: u16| -> Option<u32> {
        sk.relations
            .iter()
            .filter(|r| r.kind == 4 || r.kind == 5)
            .find(|r| r.groups.iter().flatten().any(|h| h.cls == "line" && h.id == cid as u32))
            .map(|r| r.kind)
    };
    let free = |sk: &Sketch, end: u32| -> Vec<u32> {
        let b = busy(sk);
        let pe = sk.points[&end];
        sk.points.iter().filter(|(k, q)| !b.contains(k) && hypot(**q, pe) > EPS).map(|(k, _)| *k).collect()
    };
    let flagged = |sk: &Sketch, c: &[u32]| -> Vec<u32> { c.iter().copied().filter(|k| sk.point_flags.get(k).is_some_and(|f| *f != 0)).collect() };
    // a point only a construction segment record ends on (none of the outline's): the line to it
    // is a centreline
    let constr_end = |k: u32| segs.iter().any(|x| x.3 == 0 && (x.1 == k || x.2 == k)) && !segs.iter().any(|x| x.3 != 0 && (x.1 == k || x.2 == k));
    let close = |sk: &mut Sketch, cid: u16, a: u32, c: u32| {
        if constr_end(c) {
            sk.construction.insert(sk.lines.len());
        }
        sk.lines.push((a, c));
        sk.curve_of.insert(("line".into(), cid), format!("l{}", sk.lines.len()));
        let note = format!("line {cid} has 1 end points");
        sk.dropped.retain(|d| *d != note);
    };
    for along in [true, false] {
        loop {
            let mut done = None;
            for (n, &(cid, end)) in open.iter().enumerate() {
                if !sk.points.contains_key(&end) {
                    continue;
                }
                let w = way(sk, cid);
                if along != w.is_some() {
                    continue;
                }
                let pe = sk.points[&end];
                let mut c = free(sk, end);
                if let Some(w) = w {
                    c.retain(|k| {
                        let q = sk.points[k];
                        if w == 4 { (q.1 - pe.1).abs() < EPS } else { (q.0 - pe.0).abs() < EPS }
                    });
                    if c.len() > 1 {
                        c = flagged(sk, &c);
                    }
                } else {
                    c = flagged(sk, &c);
                }
                if c.len() > 1 {
                    // (several: the one where an outline read so far stops, a curve's end no other
                    // curve meets, as a line converted from a model edge between two arcs is)
                    let at_open: Vec<u32> = c.iter().copied().filter(|k| open_end(sk, sk.points[k])).collect();
                    if at_open.len() == 1 {
                        c = at_open;
                    }
                }
                if c.len() == 1 {
                    done = Some((n, cid, end, c[0]));
                    break;
                }
            }
            let Some((n, cid, end, other)) = done else { break };
            close(sk, cid, end, other);
            open.remove(n);
        }
    }
}

/// Whether a line's or an arc's end lies at `q` that no other line or arc meets there.
fn open_end(sk: &Sketch, q: (f64, f64)) -> bool {
    const EPS: f64 = 1e-7;
    let ends: Vec<u32> = sk.lines.iter().flat_map(|l| [l.0, l.1]).chain(sk.arcs.iter().flat_map(|a| [a.0, a.1])).collect();
    ends.iter().filter(|k| sk.points.get(*k).is_some_and(|p| hypot(*p, q) < EPS)).count() == 1
}

fn is_one_end(x: &str) -> bool {
    // `line \d+ has 1 end points`
    x.strip_prefix("line ")
        .and_then(|r| r.strip_suffix(" has 1 end points"))
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit()))
}

fn sk_partial(curves: &IndexMap<(String, u16), Vec<u32>>) -> IndexMap<u16, Vec<u32>> {
    let mut p = IndexMap::new();
    for ((cn, cid), ps) in curves {
        let ps = dedup(ps);
        if cn == LINE && ps.len() != 2 {
            p.insert(*cid, ps);
        }
    }
    p
}

fn dedup(ps: &[u32]) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for p in ps {
        if !out.contains(p) {
            out.push(*p);
        }
    }
    out
}

/// Reconcile handle geometry with a uniquely matching segment record. Handle and segment
/// identifiers need not use the same numbering, so compare the endpoint identifiers.
fn recorded_arc_centres(sk: &mut Sketch) {
    let p = &sk.points;
    let d = |a: u32, b: u32| (p[&a].0 - p[&b].0).hypot(p[&a].1 - p[&b].1);
    // a circle round a point nothing counts as a centre, where the one segment record from a point
    // on its rim round to itself names a centre that is counted. The same for a circle round a
    // point more curves claim than it counts (a hole read round the centre of another)
    let mut claims = HashMap::<u32, usize>::new();
    for c in sk.arcs.iter().map(|a| a.2).chain(sk.circles.iter().map(|c| c.0)) {
        *claims.entry(c).or_default() += 1;
    }
    for (centre, radius) in sk.circles.iter_mut() {
        let over = sk.centre_of.get(centre).is_some_and(|n| claims[centre] > *n as usize);
        if !p.contains_key(centre) || !(sk.centre_of.get(centre) == Some(&0) || over) {
            continue;
        }
        let found: Vec<(u32, u32)> = sk.srec_geom.iter().filter_map(|((kind, _), &(x, y, q))| {
            let q = q?;
            (kind == "arc" && x == y && sk.circle_markers.contains(&x) && p.contains_key(&q)
                && sk.centre_of.get(&q).is_some_and(|n| *n > 0 && *n < 1000)
                && (d(*centre, x) - *radius).abs() < TOL).then_some((x, q))
        }).collect();
        if let [(x, q)] = found[..] {
            if d(q, x) > TOL && q != *centre {
                if let Some(n) = claims.get_mut(centre) { *n -= 1; }
                (*centre, *radius) = (q, d(q, x));
            }
        }
    }
    for (index, (a, b, centre)) in sk.arcs.iter_mut().enumerate() {
        if !p.contains_key(centre) || sk.centre_of.get(centre) != Some(&0) ||
            sk.centre_of.iter().any(|(q, n)| *n > 0 && p.contains_key(q) && d(*q, *centre) < TOL) {
            continue;
        }
        let mut candidates = HashSet::new();
        for ((kind, _), &(x, y, q)) in &sk.srec_geom {
            let Some(q) = q else { continue };
            if kind != "arc" || !((x == *a && y == *b) || (x == *b && y == *a)) ||
                !p.contains_key(&q) || !sk.centre_of.get(&q).is_some_and(|n| *n > 0 && *n < 1000) {
                continue;
            }
            let r = d(q, *a);
            if r > TOL && (r - d(q, *b)).abs() <= 1e-6 * r {
                candidates.insert(q);
            }
        }
        if candidates.len() == 1 {
            *centre = *candidates.iter().next().unwrap();
            sk.alt_centres.shift_remove(&index);
        }
    }

    // A counted centre can already belong to another curve. Reassign only
    // uniquely paired segments when all proposals fit the recorded capacities.
    // How ellipse-derived curves contribute to the point count is unverified.
    if !sk.ellipses.is_empty() || !sk.conics.is_empty() {
        return;
    }
    let pair = |a: u32, b: u32| (a.min(b), a.max(b));
    let mut uses = HashMap::<u32, usize>::new();
    let mut pairs = HashMap::<(u32, u32), usize>::new();
    for &(a, b, c) in &sk.arcs {
        *uses.entry(c).or_default() += 1;
        *pairs.entry(pair(a, b)).or_default() += 1;
    }
    for &(c, _) in &sk.circles {
        *uses.entry(c).or_default() += 1;
    }
    let mut records = HashMap::<(u32, u32), Vec<u32>>::new();
    for ((kind, _), &(a, b, c)) in &sk.srec_geom {
        if kind == "arc" {
            if let Some(c) = c {
                records.entry(pair(a, b)).or_default().push(c);
            }
        }
    }
    let mut proposals = Vec::new();
    for (index, &(a, b, centre)) in sk.arcs.iter().enumerate() {
        let count = sk.centre_of.get(&centre).copied().unwrap_or(0) as usize;
        let key = pair(a, b);
        let Some(qs) = records.get(&key) else { continue };
        if count == 0 || count >= 1000 || uses.get(&centre).copied().unwrap_or(0) <= count ||
            pairs.get(&key) != Some(&1) || qs.len() != 1 {
            continue;
        }
        let q = qs[0];
        let capacity = sk.centre_of.get(&q).copied().unwrap_or(0);
        if q == centre || capacity == 0 || capacity >= 1000 ||
            [a, b, centre, q].iter().any(|id| !p.contains_key(id)) {
            continue;
        }
        let radius = d(q, a);
        if d(centre, q) <= TOL || radius <= TOL || (radius - d(q, b)).abs() > 1e-6 * radius {
            continue;
        }
        proposals.push((index, centre, q));
    }
    let mut outgoing = HashMap::<u32, usize>::new();
    let mut incoming = HashMap::<u32, usize>::new();
    for &(_, c, q) in &proposals {
        *outgoing.entry(c).or_default() += 1;
        *incoming.entry(q).or_default() += 1;
    }
    for (index, c, q) in proposals {
        let excess = uses[&c] - sk.centre_of[&c] as usize;
        let spare = (sk.centre_of[&q] as usize).saturating_sub(uses.get(&q).copied().unwrap_or(0));
        if outgoing[&c] > excess || incoming[&q] > spare {
            continue;
        }
        sk.arcs[index].2 = q;
        sk.alt_centres.shift_remove(&index);
    }
    // A pair of valid centres can be exchanged even when neither point's
    // capacity is exceeded. Require both unique segment records to point to
    // the other's current centre, and preserve the number of uses.
    let mut exchanges: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (index, &(a, b, centre)) in sk.arcs.iter().enumerate() {
        let key = pair(a, b);
        let Some(qs) = records.get(&key).filter(|v| v.len() == 1) else { continue };
        let q = qs[0];
        if pairs.get(&key) != Some(&1) || q == centre
            || !sk.centre_of.get(&centre).is_some_and(|n| *n > 0 && *n < 1000)
            || !sk.centre_of.get(&q).is_some_and(|n| *n > 0 && *n < 1000)
            || [a, b, centre, q].iter().any(|id| !p.contains_key(id)) {
            continue;
        }
        let radius = d(q, a);
        let old_radius = d(centre, a);
        if !radius.is_finite() || !old_radius.is_finite() || radius <= TOL || old_radius <= TOL
            || (radius - d(q, b)).abs() > 1e-6 * radius
            || (old_radius - d(centre, b)).abs() > 1e-6 * old_radius {
            continue;
        }
        exchanges.entry((centre, q)).or_default().push(index);
    }
    for (&(centre, q), indexes) in &exchanges {
        let Some(reverse) = exchanges.get(&(q, centre)) else { continue };
        if indexes.len() != 1 || reverse.len() != 1 || indexes[0] >= reverse[0] { continue; }
        let (a, b) = (indexes[0], reverse[0]);
        sk.arcs[a].2 = q;
        sk.arcs[b].2 = centre;
        sk.alt_centres.shift_remove(&a);
        sk.alt_centres.shift_remove(&b);
    }
}

#[cfg(test)]
mod recorded_arc_tests {
    use super::*;

    #[test]
    fn a_circle_takes_the_centre_its_record_names_over_an_uncounted_point() {
        let mut sk = Sketch::new("synthetic", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (5.0, 0.0)), (3, (6.0, 0.0))]);
        sk.centre_of = [(1, 0), (2, 1), (3, 0)].into_iter().collect();
        sk.circle_markers.insert(3);
        sk.circles = vec![(1, 6.0)];
        sk.srec_geom.insert(("arc".into(), 1), (3, 3, Some(2)));
        recorded_arc_centres(&mut sk);
        assert_eq!(sk.circles, [(2, 1.0)]);
    }

    #[test]
    fn a_circle_round_an_overclaimed_point_takes_the_centre_its_record_names() {
        let mut sk = Sketch::new("synthetic", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (5.0, 0.0)), (3, (6.0, 0.0)), (4, (1.0, 0.0))]);
        sk.centre_of = [(1, 1), (2, 1)].into_iter().collect();
        sk.circle_markers.extend([3, 4]);
        sk.circles = vec![(1, 6.0), (1, 1.0)];
        sk.srec_geom.insert(("arc".into(), 1), (3, 3, Some(2)));
        sk.srec_geom.insert(("arc".into(), 2), (4, 4, Some(1)));
        recorded_arc_centres(&mut sk);
        assert_eq!(sk.circles, [(2, 1.0), (1, 1.0)]);
    }

    #[test]
    fn late_construction_circle_releases_the_recorded_centre() {
        let mut sk = Sketch::new("synthetic", 0);
        sk.points.extend([
            (2, (0.0, 0.133)),
            (4, (-0.007784019086240263, 0.05511946597354502)),
            (5, (-0.014, 0.05321904989284723)),
            (6, (-0.00013358103853597716, 0.05745843961132692)),
        ]);
        sk.centre_of = [(2, 1), (4, 0), (5, 2), (6, 0)].into_iter().collect();
        sk.circle_markers.extend([4, 6]);
        sk.circles = vec![(5, 0.0065), (2, 0.07554167849504934)];
        sk.srec_geom.insert(("arc".into(), 2), (4, 4, Some(5)));
        sk.srec_geom.insert(("arc".into(), 3), (6, 6, Some(5)));

        recorded_arc_centres(&mut sk);
        assert_eq!(sk.circles[1], (2, 0.07554167849504934));

        sk.circles.push((2, 0.081));
        sk.construction_circles.insert(2);
        recorded_arc_centres(&mut sk);
        assert_eq!(sk.circles[1].0, 5);
        assert!((sk.circles[1].1 - 0.0145).abs() < 1e-12);
    }

    fn sketch() -> Sketch {
        let mut sk = Sketch::new("synthetic", 0);
        sk.points.extend([(1, (3.0, -4.0)), (2, (3.0, 4.0)), (3, (3.0, 0.0)),
            (4, (0.0, 0.0)), (5, (9.0, -4.0)), (6, (9.0, 4.0)), (7, (6.0, 0.0))]);
        sk.arcs.push((1, 2, 3));
        sk.lines.extend([(1, 5), (2, 6)]);
        sk.centre_of.extend([(3, 0), (4, 1), (7, 1)]);
        sk.srec_geom.insert(("arc".into(), 42), (2, 1, Some(4)));
        sk
    }

    fn sweep(sk: &Sketch) -> f64 {
        let (a, b, c) = sk.arcs[0];
        let (x, y) = crate::design::arc_ends(sk, a, b, c);
        let p = &sk.points;
        let angle = |q: u32| (p[&q].1 - p[&c].1).atan2(p[&q].0 - p[&c].0);
        (angle(y) - angle(x)).rem_euclid(2.0 * std::f64::consts::PI)
    }

    #[test]
    fn unique_record_and_parallel_sides() {
        let mut sk = sketch();
        recorded_arc_centres(&mut sk);
        assert_eq!(sk.arcs[0], (1, 2, 4));
        assert!(sweep(&sk) > std::f64::consts::PI);
        sk.long_arcs.insert(0);
        assert!(sweep(&sk) < std::f64::consts::PI);
        sk.long_arcs.clear();
        sk.srec_geom.clear();
        assert!(sweep(&sk) < std::f64::consts::PI);
        sk.srec_geom.insert(("arc".into(), 42), (2, 1, Some(4)));
        sk.construction.insert(0);
        assert!(sweep(&sk) < std::f64::consts::PI);
        sk.construction.clear();
        sk.lines.push((1, 6));
        assert!(sweep(&sk) < std::f64::consts::PI);
    }

    #[test]
    fn ambiguous_record_centres_are_preserved() {
        let mut sk = sketch();
        sk.srec_geom.insert(("arc".into(), 43), (1, 2, Some(7)));
        recorded_arc_centres(&mut sk);
        assert_eq!(sk.arcs[0], (1, 2, 3));
        sk.srec_geom.clear();
        sk.srec_geom.insert(("arc".into(), 42), (1, 5, Some(4)));
        recorded_arc_centres(&mut sk);
        assert_eq!(sk.arcs[0], (1, 2, 3));
    }

    #[test]
    fn overclaimed_centre_uses_unique_record_with_spare_capacity() {
        let mut sk = sketch();
        sk.centre_of.insert(3, 1);
        sk.circles.push((3, 0.001));
        sk.alt_centres.insert(0, (9.0, 0.0));
        recorded_arc_centres(&mut sk);
        assert_eq!(sk.arcs, [(1, 2, 4)]);
        assert_eq!(sk.circles, [(3, 0.001)]);
        assert!(sk.alt_centres.is_empty());
    }

    #[test]
    fn overclaimed_centre_requires_unique_record_and_capacity() {
        for ambiguity in 0..7 {
            let mut sk = sketch();
            sk.centre_of.insert(3, 1);
            sk.circles.push((3, 0.001));
            match ambiguity {
                0 => { sk.srec_geom.insert(("arc".into(), 43), (1, 2, Some(7))); }
                1 => sk.arcs.push((1, 2, 3)),
                2 => sk.circles.push((4, 0.001)),
                3 => { sk.srec_geom.insert(("arc".into(), 42), (1, 5, Some(4))); }
                4 => { sk.points.insert(4, (0.0, 1.0)); }
                5 => sk.ellipses.push((7, 5, 0.001)),
                _ => sk.conics.push((1, 2, 5, 0.5)),
            }
            let before = sk.arcs.clone();
            recorded_arc_centres(&mut sk);
            assert_eq!(sk.arcs, before);
        }
    }

    #[test]
    fn reciprocal_centres_require_two_unique_segment_records() {
        let make = || {
            let mut sk = Sketch::new("synthetic", 0);
            sk.points.extend([(1, (0.0, -1.0)), (2, (0.0, 1.0)),
                (3, (0.0, -2.0)), (4, (0.0, 2.0)), (5, (-1.0, 0.0)), (6, (1.0, 0.0))]);
            sk.arcs.extend([(1, 2, 5), (3, 4, 6)]);
            sk.centre_of.extend([(5, 1), (6, 1)]);
            sk.srec_geom.insert(("arc".into(), 10), (1, 2, Some(6)));
            sk.srec_geom.insert(("arc".into(), 11), (3, 4, Some(5)));
            sk
        };
        let mut sk = make();
        recorded_arc_centres(&mut sk);
        assert_eq!(sk.arcs, [(1, 2, 6), (3, 4, 5)]);
        for ambiguity in 0..3 {
            let mut sk = make();
            match ambiguity {
                0 => { sk.srec_geom.remove(&("arc".into(), 11)); }
                1 => { sk.srec_geom.insert(("arc".into(), 12), (2, 1, Some(6))); }
                _ => { sk.points.insert(6, (1.0, 0.5)); }
            }
            let before = sk.arcs.clone();
            recorded_arc_centres(&mut sk);
            assert_eq!(sk.arcs, before);
        }
    }

    #[test]
    fn sweep_indices_survive_profile_selection() {
        let mut sk = sketch();
        recorded_arc_centres(&mut sk);
        sk.arcs.push((1, 2, 7));
        let before = [crate::design::arc_ends_at(&sk, 0), crate::design::arc_ends_at(&sk, 1)];
        sk.long_arcs.insert(0);
        assert_eq!(crate::design::arc_ends_at(&sk, 0), (before[0].1, before[0].0));
        assert_eq!(crate::design::arc_ends_at(&sk, 1), before[1]);
        let dropped = select_sketch_loops(&sk, &[vec!["a2".into()]]);
        assert!(dropped.long_arcs.is_empty());
        sk.long_arcs = [1].into_iter().collect();
        let kept = select_sketch_loops(&sk, &[vec!["a2".into()]]);
        assert_eq!(kept.long_arcs, [0].into_iter().collect());
        assert_eq!(crate::design::arc_ends_at(&kept, 0), (before[1].1, before[1].0));
    }

}

/// A circle or arc whose centre, as chosen, the file says is no curve's centre (`centre_of` 0):
/// the nearest point that is one and has no curve yet (an arc's as far from both its ends), where
/// there is any. Seen: a circle's point and its centre are mostly numbered one after the other,
/// but a hole at the end of a centreline has the line's end as its centre, numbered before it.
fn counted_centres(sk: &mut Sketch, curves: &IndexMap<(String, u16), Vec<u32>>) {
    let p = sk.points.clone();
    let d = |a: u32, c: u32| hypot(p[&a], p[&c]);
    let mut free: HashMap<u32, i64> = sk.centre_of.iter().filter(|(q, n)| **n > 0 && **n < 1000 && p.contains_key(*q)).map(|(q, n)| (*q, *n as i64)).collect();
    for c in sk.circles.iter().map(|x| x.0).chain(sk.arcs.iter().map(|x| x.2)) {
        if let Some(n) = free.get_mut(&c) {
            *n -= 1;
        }
    }
    let mut named: Vec<(String, Vec<u32>)> = Vec::new();
    for ((cn, id), ps) in curves.iter().filter(|((cn, _), _)| cn == ARC) {
        if let Some(c) = sk.curve_of.get(&("arc".to_string(), *id)).filter(|_| cn == ARC) {
            named.push((c.clone(), dedup(ps)));
        }
    }
    for (curve, ends) in named {
        let (kind, Ok(n)) = (&curve[..1], curve[1..].parse::<usize>()) else { continue };
        let c = match kind {
            "c" => sk.circles[n - 1].0,
            "a" => sk.arcs[n - 1].2,
            _ => continue,
        };
        // (a point at the same place may carry the count)
        if sk.centre_of.get(&c) != Some(&0) || sk.centre_of.iter().any(|(q, n)| *n > 0 && p.contains_key(q) && d(*q, c) < TOL) {
            continue;
        }
        let best = free
            .iter()
            .filter(|(q, n)| **n > 0 && ends.iter().all(|e| d(**q, *e) > TOL && (d(**q, *e) - d(**q, ends[0])).abs() < TOL))
            .map(|(q, _)| *q)
            .min_by(|a, b| d(*a, ends[0]).total_cmp(&d(*b, ends[0])).then(a.cmp(b)));
        let Some(q) = best else { continue };
        *free.get_mut(&q).unwrap() -= 1;
        if kind == "c" {
            sk.circles[n - 1] = (q, d(q, ends[0]));
        } else {
            sk.arcs[n - 1].2 = q;
        }
    }
}

/// Lines, arcs and circles from the curves read, with each arc's and circle's centre.
fn place_curves(sk: &mut Sketch, curves: &IndexMap<(String, u16), Vec<u32>>, plain: &[u32], straight: &HashSet<(u32, u32)>) {
    let p = sk.points.clone();
    let d = |a: u32, c: u32| hypot(p[&a], p[&c]);
    let mut used: HashSet<u32> = HashSet::new();
    let line_ends: Vec<(u32, u32)> = curves
        .iter()
        .filter(|((cn, _), ps)| cn == LINE && dedup(ps).len() == 2)
        .map(|(_, ps)| {
            let v = dedup(ps);
            (v[0], v[1])
        })
        .collect();
    // a circle's point and its centre are numbered one after the other
    let one_end: HashSet<u32> =
        curves.iter().filter(|((cn, _), ps)| cn == ARC && dedup(ps).len() == 1).map(|(_, ps)| ps[0]).collect();
    let on_arc: HashSet<u32> = curves.iter().filter(|((cn, _), _)| cn == ARC).flat_map(|(_, ps)| ps.iter().copied()).collect();
    let reserved: HashSet<u32> = one_end
        .iter()
        .filter(|q| p.contains_key(&(**q + 1)) && !on_arc.contains(&(**q + 1)) && d(**q, **q + 1) > TOL)
        .map(|q| q + 1)
        .collect();
    let tangent_joins = |c: u32, ends: &[u32]| -> i32 {
        let mut n = 0;
        for &e in ends {
            for &(a2, b2) in &line_ends {
                if e == a2 || e == b2 {
                    let o = if e == a2 { b2 } else { a2 };
                    let (ux, uy) = (p[&o].0 - p[&e].0, p[&o].1 - p[&e].1);
                    let (rx, ry) = (p[&e].0 - p[&c].0, p[&e].1 - p[&c].1);
                    if (ux * rx + uy * ry).abs() <= 1e-6 * ux.hypot(uy) * rx.hypot(ry) {
                        n += 1;
                    }
                }
            }
        }
        n
    };
    let centre_for = |ends: &[u32], used: &HashSet<u32>| -> Option<u32> {
        let top = *ends.iter().max().unwrap();
        if ends.len() == 1 && reserved.contains(&(top + 1)) {
            return Some(top + 1);
        }
        let by_dist = |v: &mut Vec<u32>, to: u32| v.sort_by(|a, c| d(*a, to).total_cmp(&d(*c, to)));
        if ends.len() == 1 && one_end.contains(&(top + 1)) {
            let mut near: Vec<u32> = p.keys().copied().filter(|c| !on_arc.contains(c) && !reserved.contains(c) && d(*c, top) > TOL).collect();
            by_dist(&mut near, top);
            if let Some(n) = near.first() {
                return Some(*n);
            }
        }
        if ends.len() == 1 {
            let mut cands: Vec<u32> = plain.iter().copied().filter(|c| *c > top && !used.contains(c) && !reserved.contains(c) && d(*c, ends[0]) > TOL).collect();
            cands.sort();
            if cands.is_empty() {
                cands = plain.iter().copied().filter(|c| *c > top && d(*c, ends[0]) > TOL).collect();
                cands.sort();
            }
            if cands.is_empty() {
                let mut near: Vec<u32> = plain.iter().copied().filter(|c| !used.contains(c) && d(*c, ends[0]) > TOL).collect();
                by_dist(&mut near, ends[0]);
                if near.is_empty() {
                    near = plain.iter().copied().filter(|c| d(*c, ends[0]) > TOL).collect();
                    by_dist(&mut near, ends[0]);
                }
                return near.first().copied();
            }
            return Some(cands[0]);
        }
        let eq = |c: u32| (d(c, ends[0]) - d(c, ends[1])).abs() < TOL && d(c, ends[0]) > TOL;
        // where the curves at its ends say where its centre is: a line from an end to the
        // centre (a radius), or another arc at an end whose centre lies on the same radius
        // (tangent there); points at the same place count as one
        let at = |x: u32, y: u32| d(x, y) < TOL;
        let more_joins = |c: u32| -> i32 {
            let mut n = 0;
            for &e in ends {
                for &(a2, b2) in &line_ends {
                    for (x, o) in [(a2, b2), (b2, a2)] {
                        if at(x, e) && at(o, c) {
                            n += 1;
                        }
                    }
                }
                for ((cn, _), ps) in curves.iter() {
                    let v = dedup(ps);
                    if cn != ARC || v.len() != 2 || !v.contains(&e) || ends.iter().all(|x| v.contains(x)) {
                        continue;
                    }
                    let o = if v[0] == e { v[1] } else { v[0] };
                    let (cx, cy) = (p[&c].0 - p[&e].0, p[&c].1 - p[&e].1);
                    let tangent = p.iter().any(|(q, xy)| {
                        *q != e && *q != o && (hypot(*xy, p[&e]) - hypot(*xy, p[&o])).abs() < TOL && hypot(*xy, p[&e]) > TOL && {
                            let (qx, qy) = (xy.0 - p[&e].0, xy.1 - p[&e].1);
                            (cx * qy - cy * qx).abs() <= 1e-6 * cx.hypot(cy) * qx.hypot(qy)
                        }
                    });
                    if tangent {
                        n += 1;
                    }
                }
            }
            n
        };
        let pool = |c: u32| -> u8 {
            if plain.contains(&c) && !used.contains(&c) {
                0
            } else if plain.contains(&c) {
                1
            } else {
                2
            }
        };
        let cands: Vec<u32> = p.keys().copied().filter(|c| !ends.contains(c) && eq(*c)).collect();
        // without such joins, as before: a point on no curve and no centre yet first
        let best = cands.iter().copied().map(|c| more_joins(c)).max().unwrap_or(0);
        let cands: Vec<u32> = if best > 0 {
            cands.into_iter().filter(|c| more_joins(*c) == best).collect()
        } else {
            let lowest = cands.iter().map(|c| pool(*c)).min().unwrap_or(0);
            cands.into_iter().filter(|c| pool(*c) == lowest).collect()
        };
        cands.into_iter().min_by(|a, c| {
            let ka = (-tangent_joins(*a, ends), pool(*a), *a <= top, d(*a, ends[0]), *a);
            let kc = (-tangent_joins(*c, ends), pool(*c), *c <= top, d(*c, ends[0]), *c);
            ka.0.cmp(&kc.0).then(ka.1.cmp(&kc.1)).then(ka.2.cmp(&kc.2)).then(ka.3.total_cmp(&kc.3)).then(ka.4.cmp(&kc.4))
        })
    };
    let mut items: Vec<(&(String, u16), &Vec<u32>)> = curves.iter().collect();
    items.sort_by_key(|(_, ps)| *ps.iter().max().unwrap()); // stable, as Python's sorted
    for ((cname, cid), ps) in items {
        let ps = dedup(ps);
        if cname == LINE {
            if ps.len() == 2 {
                sk.lines.push((ps[0], ps[1]));
                sk.curve_of.insert(("line".into(), *cid), format!("l{}", sk.lines.len()));
            } else {
                sk.problems.push(format!("line {cid} has {} end points", ps.len()));
            }
        } else if ps.len() == 1 || ps.len() == 2 {
            // a centred rectangle's side read as an arc: the centre is as far from one of its ends
            // as from the other, so only the curve records say it is straight
            if ps.len() == 2 && !curves.contains_key(&(LINE.to_string(), *cid)) && straight.contains(&(ps[0].min(ps[1]), ps[0].max(ps[1]))) {
                sk.lines.push((ps[0], ps[1]));
                sk.curve_of.insert(("arc".into(), *cid), format!("l{}", sk.lines.len()));
                continue;
            }
            let Some(c) = centre_for(&ps, &used) else {
                // two ends and no point of the sketch as far from one as from the other: a line
                // whose handle tag was taken for an arc's (a rectangle's four sides with their
                // horizontal and vertical relations); its relations, dimensions and region
                // still name it as the arc it was read as
                let centred = ps.len() == 2 && p.keys().any(|q| (d(*q, ps[0]) - d(*q, ps[1])).abs() < TOL && d(*q, ps[0]) > TOL);
                if ps.len() == 2 && !centred && !curves.contains_key(&(LINE.to_string(), *cid)) && d(ps[0], ps[1]) > TOL {
                    sk.lines.push((ps[0], ps[1]));
                    sk.curve_of.insert(("arc".into(), *cid), format!("l{}", sk.lines.len()));
                    continue;
                }
                sk.problems.push(format!("arc {cid}: no centre found (ends {})", py_list(&ps)));
                continue;
            };
            used.insert(c);
            if ps.len() == 2 {
                sk.arcs.push((ps[0], ps[1], c));
                sk.curve_of.insert(("arc".into(), *cid), format!("a{}", sk.arcs.len()));
            } else {
                sk.circle_markers.insert(ps[0]);
                sk.circles.push((c, d(c, ps[0])));
                sk.curve_of.insert(("arc".into(), *cid), format!("c{}", sk.circles.len()));
            }
        } else {
            sk.problems.push(format!("arc {cid} has {} points", ps.len()));
        }
    }
}

pub fn py_list(v: &[u32]) -> String {
    format!("[{}]", v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", "))
}

/// A circle read from one point whose centre wasn't found: a missing point numbered next to the
/// circle's point that a coincident relation (9) puts on a point read is its centre.
/// A circle whose radius is none of the sketch's circle dimensions, where it has some: through
/// the point it was read through, the one point at a dimensioned radius is its centre (see the Python).
fn dimensioned_circles(sk: &mut Sketch) {
    let mut radii: Vec<f64> = sk.dims.iter().filter(|d| d.cls == "sgCircleDim" && d.value != 0.0).map(|d| d.value.abs() / 2.0).collect();
    radii.sort_by(f64::total_cmp);
    radii.dedup();
    if radii.is_empty() {
        return;
    }
    let p = sk.points.clone();
    let d = |a: u32, c: u32| (p[&a].0 - p[&c].0).hypot(p[&a].1 - p[&c].1);
    let mut ids: Vec<u32> = p.keys().copied().collect();
    ids.sort();
    exchanged_centres(sk, &radii, &ids);
    for n in 0..sk.circles.len() {
        let (c, r) = sk.circles[n];
        if radii.iter().any(|rr| (r - rr).abs() <= 1e-9) {
            continue;
        }
        let through: Vec<u32> = ids.iter().copied().filter(|&q| q != c && (d(c, q) - r).abs() <= 1e-9).collect();
        if through.len() != 1 {
            continue;
        }
        let t = through[0];
        let centres: Vec<u32> = sk.circles.iter().enumerate().filter(|(k, _)| *k != n).map(|(_, cc)| cc.0).collect();
        let mut hits: Vec<(u32, f64)> = Vec::new();
        for &q in &ids {
            for &rr in &radii {
                if q != t && q != c && !centres.contains(&q) && (d(q, t) - rr).abs() <= 1e-9 {
                    hits.push((q, rr));
                }
            }
        }
        if hits.len() == 1 {
            sk.circles[n] = hits[0];
        }
    }
}

/// Circles of no dimensioned radius that have each other's centres (three of eight equal holes,
/// read 500 to 750 mm where the sketch dimensions 6.5): where, among their centres, the point each
/// is read through has just one at a dimensioned radius, and no two the same, those.
fn exchanged_centres(sk: &mut Sketch, radii: &[f64], ids: &[u32]) {
    let p = &sk.points;
    let d = |a: u32, c: u32| hypot(p[&a], p[&c]);
    let off: Vec<usize> = (0..sk.circles.len()).filter(|&n| p.contains_key(&sk.circles[n].0) && !radii.iter().any(|r| (sk.circles[n].1 - r).abs() <= 1e-9)).collect();
    if off.len() < 2 {
        return;
    }
    let mut now: Vec<(usize, (u32, f64))> = Vec::new();
    for &n in &off {
        let (c, r) = sk.circles[n];
        let through: Vec<u32> = ids.iter().copied().filter(|&q| q != c && (d(c, q) - r).abs() <= 1e-9).collect();
        let hits: Vec<(u32, f64)> = off
            .iter()
            .flat_map(|&k| radii.iter().map(move |&r| (k, r)))
            .map(|(k, r)| (sk.circles[k].0, r))
            .filter(|&(q, r)| through.iter().any(|&t| q != t && (d(q, t) - r).abs() <= 1e-9))
            .collect();
        if hits.len() != 1 || now.iter().any(|x| x.1 .0 == hits[0].0) {
            return;
        }
        now.push((n, hits[0]));
    }
    for (n, c) in now {
        sk.circles[n] = c;
    }
}

/// A point a symmetric relation places, whose record leaves it at the origin (seen: the corner
/// of a rectangle mirrored about a centreline, the rectangle's other corners in place): put as
/// the mirror of its partner about the axis another pair of the same relation line shows (the
/// line through the middle of that pair, square to it). A point at the origin that is its
/// partner's mirror stays. Where the records don't say what the relation ties (a handle's class
/// not read), the two are taken as points only if two other pairs of the line show the same axis.
fn symmetric_points(sk: &mut Sketch) {
    let mut pairs: Vec<(u32, u32, u32)> = Vec::new();
    let mut unnamed = false;
    for r in sk.relations.iter().filter(|r| r.kind == 11) {
        for g in &r.groups {
            let ps: Vec<u32> = g.iter().filter(|h| h.cls == "point" || h.cls == "?").map(|h| sk.handle_point(h.id)).collect();
            let ls: Vec<u32> = g.iter().filter(|h| h.cls == "line").map(|h| h.id).collect();
            if ps.len() == 2 && ls.len() == 1 {
                unnamed |= g.iter().any(|h| h.cls == "?");
                pairs.push((ps[0], ps[1], ls[0]));
            }
        }
    }
    let origin = sk.origin_point();
    let zero = |p: (f64, f64)| p.0.abs() < 1e-12 && p.1.abs() < 1e-12;
    for &(p, q, l) in &pairs {
        let (Some(&a), Some(&b)) = (sk.points.get(&p), sk.points.get(&q)) else { continue };
        let (fix, from) = match (zero(a) && Some(p) != origin, zero(b) && Some(q) != origin) {
            (true, false) => (p, b),
            (false, true) => (q, a),
            _ => continue,
        };
        let shown: Vec<((f64, f64), (f64, f64))> = pairs.iter().filter(|x| x.2 == l && x.0 != fix && x.1 != fix).filter_map(|&(u, v, _)| {
            let (&pu, &pv) = (sk.points.get(&u)?, sk.points.get(&v)?);
            let (dx, dy) = (pv.0 - pu.0, pv.1 - pu.1);
            let n = (dx * dx + dy * dy).sqrt();
            (!zero(pu) && !zero(pv) && n > 1e-9).then(|| (((pu.0 + pv.0) / 2.0, (pu.1 + pv.1) / 2.0), (dx / n, dy / n)))
        }).collect();
        // (the pair's middle on the other's axis, square to the same direction)
        let same_axis = |a: &((f64, f64), (f64, f64)), b: &((f64, f64), (f64, f64))| {
            (a.1 .0 * b.1 .1 - a.1 .1 * b.1 .0).abs() < 1e-6 && ((b.0 .0 - a.0 .0) * a.1 .0 + (b.0 .1 - a.0 .1) * a.1 .1).abs() < 1e-6
        };
        let axis = if unnamed { shown.iter().find(|a| shown.iter().filter(|b| same_axis(a, b)).count() >= 2) } else { shown.first() };
        let Some(&(m, nr)) = axis else { continue };
        let s = (from.0 - m.0) * nr.0 + (from.1 - m.1) * nr.1;
        let to = (from.0 - 2.0 * s * nr.0, from.1 - 2.0 * s * nr.1);
        if to.0.abs() > 1e-9 || to.1.abs() > 1e-9 {
            sk.points.insert(fix, to);
        }
    }
}

/// A circle's incorrectly selected centre can make it appear much larger than its
/// pattern copies. Two other linked circles establish a rigid motion from their
/// recorded circumference points and centres. The moved source must also pass
/// through the target's own circumference point. Ambiguity leaves it unchanged.
fn recover_pattern_circles(sk: &mut Sketch, curves: &IndexMap<(String, u16), Vec<u32>>) {
    const EPS: f64 = 1e-9;
    type Point = (f64, f64);
    #[derive(Clone, Copy)]
    struct Circle { index: usize, centre: Point, marker: Point, radius: f64 }
    let mut circles = HashMap::<u32, Circle>::new();
    for ((kind, hid), cid) in &sk.curve_of {
        if kind != "arc" { continue }
        let Some(i) = cid.strip_prefix('c').and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1)) else { continue };
        let Some(&(centre, radius)) = sk.circles.get(i) else { continue };
        let Some(markers) = curves.get(&(ARC.into(), *hid)) else { continue };
        let markers = dedup(markers);
        if markers.len() != 1 { continue }
        let (Some(&p), Some(&m)) = (sk.points.get(&centre), sk.points.get(&markers[0])) else { continue };
        if ![p.0, p.1, m.0, m.1, radius].iter().all(|v| v.is_finite())
            || radius <= EPS || (hypot(p, m) - radius).abs() > EPS { continue }
        circles.insert(*hid as u32, Circle { index: i, centre: p, marker: m, radius });
    }
    let mut links = HashSet::new();
    for r in sk.relations.iter().filter(|r| r.kind == 57) {
        for g in &r.groups {
            let arcs: Vec<u32> = g.iter().filter(|h| h.cls == "arc").map(|h| h.id).collect();
            if arcs.len() == 2 && arcs[0] != arcs[1] && arcs.iter().all(|h| circles.contains_key(h)) {
                links.insert((arcs[0], arcs[1]));
                links.insert((arcs[1], arcs[0]));
            }
        }
    }
    if !(3..=192).contains(&links.len()) { return }
    let mut links: Vec<_> = links.into_iter().collect();
    links.sort_unstable();
    let mut proposals: HashMap<usize, Vec<(Point, f64)>> = HashMap::new();
    for &(src, dst) in &links {
        let (source, dest) = (circles[&src], circles[&dst]);
        if (source.radius - dest.radius).abs() <= EPS { continue }
        let witnesses: Vec<_> = links.iter().copied().filter(|&(a, b)| {
            a != b && a != src && a != dst && b != src && b != dst
                && (circles[&a].radius - source.radius).abs() <= EPS
                && (circles[&b].radius - source.radius).abs() <= EPS
        }).collect();
        for (n, &(a, b)) in witnesses.iter().enumerate() {
            for &(c, d) in &witnesses[n + 1..] {
                if a == c || a == d || b == c || b == d { continue }
                let (a, b, c, d) = (circles[&a], circles[&b], circles[&c], circles[&d]);
                let length = hypot(a.marker, c.marker);
                if length <= EPS || (length - hypot(b.marker, d.marker)).abs() > EPS { continue }
                let (ux, uy) = (c.marker.0 - a.marker.0, c.marker.1 - a.marker.1);
                let (vx, vy) = (d.marker.0 - b.marker.0, d.marker.1 - b.marker.1);
                let (co, sn) = ((ux*vx + uy*vy) / length.powi(2), (ux*vy - uy*vx) / length.powi(2));
                let move_point = |p: Point| {
                    let (x, y) = (p.0 - a.marker.0, p.1 - a.marker.1);
                    (b.marker.0 + co*x - sn*y, b.marker.1 + sn*x + co*y)
                };
                if hypot(move_point(a.centre), b.centre) > EPS || hypot(move_point(c.centre), d.centre) > EPS
                    || hypot(move_point(source.marker), dest.marker) > EPS { continue }
                let centre = move_point(source.centre);
                if (hypot(centre, dest.marker) - source.radius).abs() <= EPS {
                    proposals.entry(dest.index).or_default().push((centre, source.radius));
                }
            }
        }
    }
    let mut proposals: Vec<_> = proposals.into_iter().collect();
    proposals.sort_by_key(|(i, _)| *i);
    for (i, options) in proposals {
        let (centre, radius) = options[0];
        if options.iter().skip(1).any(|(p, r)| hypot(centre, *p) > EPS || (radius - r).abs() > EPS) { continue }
        let pid = sk.points.keys().copied().max().unwrap_or(0).saturating_add(1).max(20_000_000);
        if sk.points.contains_key(&pid) { continue }
        sk.points.insert(pid, centre);
        sk.circles[i] = (pid, radius);
    }
}

#[cfg(test)]
mod pattern_circle_tests {
    include!("pattern_circle_tests.rs");
}

fn centres_from_relations(sk: &mut Sketch) {
    for pr in sk.problems.clone() {
        let Some(rest) = pr.strip_prefix("arc ") else { continue };
        let Some((cid, ends)) = rest.split_once(": no centre found (ends [") else { continue };
        let Some(ends) = ends.strip_suffix("])") else { continue };
        let (Ok(cid), Ok(end)) = (cid.parse::<u16>(), ends.parse::<u32>()) else { continue };
        let mut at: Option<u32> = None;
        for r in &sk.relations {
            if r.kind != 9 {
                continue;
            }
            for g in &r.groups {
                let ids: Vec<u32> = g.iter().filter(|h| h.cls == "point").map(|h| sk.handle_point(h.id)).collect();
                if ids.len() != 2 {
                    continue;
                }
                for (a, c) in [(ids[0], ids[1]), (ids[1], ids[0])] {
                    if (a + 1 == end || a == end + 1) && !sk.points.contains_key(&a) && sk.points.contains_key(&c) && c != end && at.is_none() {
                        at = Some(c);
                    }
                }
            }
        }
        let Some(mut at) = at else { continue };
        let mut r = hypot(sk.points[&at], sk.points[&end]);
        // where the sketch dimensions its circles and that radius is none of them, the one
        // point at a dimensioned radius from the circle's point (within 1 %) is its centre: a
        // relation read onto the origin gave a 75 mm circle where the sketch dimensions 17 mm
        let radii: Vec<f64> = sk.dims.iter().filter(|d| d.cls == "sgCircleDim" && d.value != 0.0).map(|d| d.value.abs() / 2.0).collect();
        let near = |x: f64, rr: f64| (x - rr).abs() <= 0.01 * rr;
        if !radii.is_empty() && !radii.iter().any(|rr| near(r, *rr)) {
            let hits: Vec<u32> = sk.points.iter().filter(|(q, xy)| **q != end && radii.iter().any(|rr| near(hypot(**xy, sk.points[&end]), *rr))).map(|(q, _)| *q).collect();
            if hits.len() == 1 {
                at = hits[0];
                r = hypot(sk.points[&at], sk.points[&end]);
            }
        }
        if r < TOL {
            continue;
        }
        sk.problems.retain(|x| *x != pr);
        sk.circles.push((at, r));
        sk.curve_of.insert(("arc".into(), cid), format!("c{}", sk.circles.len()));
    }
}

/// Recover unresolved line-distance references from their saved relations. A reference is built
/// only from incidence points whose line is fixed by at least two points, or by an orientation and
/// one point. Every distance using the reference must match exactly.
/// Recover a construction reference when two independently dimensioned pairs
/// establish the same midline. The reference never becomes profile geometry.
fn recover_symmetric_dimension_lines(sk: &mut Sketch) {
    const EPS: f64 = 1e-9;
    type Point = (f64, f64);
    fn pair(d: &Dim) -> Option<(u32, u32)> {
        if d.cls != "sgLLDist" || d.handles.len() != 2 || d.handles.iter().any(|h| h.cls != "sgLineHandle") {
            return None;
        }
        let (a, b) = (d.handles[0].id, d.handles[1].id);
        (a != b).then_some((a, b))
    }
    fn line(sk: &Sketch, h: u32) -> Option<(Point, Point)> {
        let cid = sk.curve_of.get(&( "line".into(), u16::try_from(h).ok()?))?;
        let n = cid.strip_prefix('l')?.parse::<usize>().ok()?.checked_sub(1)?;
        let &(a, b) = sk.lines.get(n)?;
        let (&p, &q) = (sk.points.get(&a)?, sk.points.get(&b)?);
        (p.0.is_finite() && p.1.is_finite() && q.0.is_finite() && q.1.is_finite() && hypot(p, q) > EPS).then_some((p, q))
    }
    fn dot(a: Point, b: Point) -> f64 { a.0*b.0 + a.1*b.1 }
    fn cross(a: Point, b: Point) -> f64 { a.0*b.1 - a.1*b.0 }
    struct Witness {
        source: u32, distance: f64, base: (Point, Point), normal: Point, opposites: Vec<Point>,
    }
    let mut missing: Vec<u32> = sk.dims.iter().filter_map(pair).flat_map(|(a, b)| [a, b])
        .filter(|&h| u16::try_from(h).ok().is_some_and(|id| !sk.curve_of.contains_key(&( "line".into(), id)))).collect();
    missing.sort();
    missing.dedup();
    for hid in missing {
        if sk.srec_geom.contains_key(&( "line".into(), hid as u16)) || sk.relations.iter().any(|r|
            r.groups.iter().any(|g| g.iter().any(|h| h.cls == "line" && h.id == hid))) { continue }
        let uses: Vec<&Dim> = sk.dims.iter().filter(|d| d.handles.iter().any(|h| h.cls == "sgLineHandle" && h.id == hid)).collect();
        if uses.len() < 2 || uses.iter().any(|d| pair(d).is_none()) { continue }
        let mut witnesses = Vec::new();
        for d in &uses {
            let (a, b) = pair(d).unwrap();
            let other = if a == hid { b } else { a };
            let Some(base) = line(sk, other) else { break };
            let distance = d.value.abs();
            if !distance.is_finite() || distance <= EPS { break }
            let (p, q) = base;
            let len = hypot(p, q);
            let normal = (-(q.1-p.1)/len, (q.0-p.0)/len);
            let offset = dot(normal, p);
            let mut opposites = Vec::new();
            for control in &sk.dims {
                let Some((a, b)) = pair(control) else { continue };
                if (a != other && b != other) || !control.value.is_finite() || (control.value.abs()-2.0*distance).abs() > EPS { continue }
                let Some((r, s)) = line(sk, if a == other { b } else { a }) else { continue };
                let direction = (s.0-r.0, s.1-r.1);
                if dot(normal, direction).abs() > EPS * direction.0.hypot(direction.1) { continue }
                if ((dot(normal, r)-offset).abs()-2.0*distance).abs() <= EPS { opposites.push(r); }
            }
            witnesses.push(Witness { source: other, distance, base, normal, opposites });
        }
        if witnesses.len() != uses.len() || witnesses.iter().map(|w| w.source).collect::<HashSet<_>>().len() < 2 { continue }
        let first = &witnesses[0];
        if first.opposites.is_empty() || !witnesses.iter().any(|w| (w.distance-first.distance).abs() > EPS) { continue }
        let normal = first.normal;
        let mut centers: Vec<f64> = Vec::new();
        for &opposite in &first.opposites {
            let center = (dot(normal, first.base.0) + dot(normal, opposite)) / 2.0;
            if centers.iter().any(|c| (c-center).abs() <= EPS) { continue }
            if witnesses.iter().all(|w| {
                let offset = dot(normal, w.base.0);
                cross(normal, w.normal).abs() <= EPS && ((offset-center).abs()-w.distance).abs() <= EPS
                    && w.opposites.iter().any(|&p| (dot(normal, p)-(2.0*center-offset)).abs() <= EPS)
            }) { centers.push(center); }
        }
        if centers.len() != 1 { continue }
        let shift = centers[0] - dot(normal, first.base.0);
        let base = first.base;
        if sk.point_order.is_empty() { sk.point_order.extend(sk.points.keys().copied()); }
        let mut ids = Vec::new();
        for p in [base.0, base.1] {
            let xy = (p.0 + shift*normal.0, p.1 + shift*normal.1);
            let existing = sk.points.iter().find(|(_, &v)| hypot(v, xy) <= 1e-12).map(|(&id, _)| id);
            let id = existing.unwrap_or_else(|| {
                let id = sk.points.keys().max().copied().unwrap_or(0) + 1;
                sk.points.insert(id, xy);
                id
            });
            ids.push(id);
        }
        sk.lines.push((ids[0], ids[1]));
        sk.construction.insert(sk.lines.len()-1);
        sk.curve_of.insert(("line".into(), hid as u16), format!("l{}", sk.lines.len()));
    }
}

fn recover_dimension_lines(sk: &mut Sketch) {
    fn point_option(handle: u32, mode: &str, p: &IndexMap<u32, (f64, f64)>, order: &[u32]) -> Option<u32> {
        let pid = match mode {
            "offset" => handle.checked_add(1),
            "direct" => Some(handle),
            "position" => order.get(handle as usize).copied(),
            _ => handle.checked_sub(1).and_then(|h| order.get(h as usize).copied()),
        }?;
        p.contains_key(&pid).then_some(pid)
    }

    fn on_curve(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, pid: u32, kind: &str, hid: u32) -> bool {
        let Some(cid) = sk.curve_of.get(&(kind.to_string(), hid as u16)).filter(|cid| !cid.is_empty()) else { return false };
        if kind == "line" && cid.starts_with('l') {
            let Some(&(a, b)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) else { return false };
            let (Some(&pa), Some(&pb), Some(&point)) = (p.get(&a), p.get(&b), p.get(&pid)) else { return false };
            let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
            let length = dx.hypot(dy);
            return length > 0.0 && ((point.0 - pa.0) * dy - (point.1 - pa.1) * dx).abs() <= 1e-9 * length;
        }
        if kind == "arc" {
            let Some(n) = cid[1..].parse::<usize>().ok().map(|n| n.saturating_sub(1)) else { return false };
            let (centre, radius) = if cid.starts_with('a') {
                let Some(&(a, _b, centre)) = sk.arcs.get(n) else { return false };
                let (Some(&pa), Some(&pc)) = (p.get(&a), p.get(&centre)) else { return false };
                (centre, hypot(pa, pc))
            } else {
                let Some(&(centre, radius)) = sk.circles.get(n) else { return false };
                (centre, radius)
            };
            let (Some(&point), Some(&pc)) = (p.get(&pid), p.get(&centre)) else { return false };
            return (hypot(point, pc) - radius).abs() <= 1e-9;
        }
        false
    }

    fn make_candidate(
        points: &[u32],
        orientation: Option<&str>,
        p: &mut IndexMap<u32, (f64, f64)>,
        sketch_points: &mut IndexMap<u32, (f64, f64)>,
    ) -> Option<(u32, u32)> {
        let unique = dedup(points);
        if unique.len() >= 2 {
            for (i, &a) in unique.iter().enumerate() {
                for &b in &unique[i + 1..] {
                    if hypot(p[&a], p[&b]) > TOL {
                        return Some((a, b));
                    }
                }
            }
            return None;
        }
        if unique.len() != 1 || orientation.is_none() {
            return None;
        }
        let a = unique[0];
        let (u, v) = p[&a];
        let horizontal = orientation == Some("horizontal");
        let mut ids: Vec<u32> = p.keys().copied().collect();
        ids.sort();
        let existing = ids.into_iter().find(|&pid| {
            pid != a && if horizontal { (p[&pid].1 - v).abs() < 1e-12 } else { (p[&pid].0 - u).abs() < 1e-12 }
        });
        let b = existing.unwrap_or_else(|| {
            let b = p.keys().max().copied().unwrap_or(0) + 1;
            let point = if horizontal { (u + 0.01, v) } else { (u, v + 0.01) };
            p.insert(b, point);
            sketch_points.insert(b, point);
            b
        });
        Some((a, b))
    }

    fn line_of(sk: &Sketch, handle: u32, proposed: &HashMap<u32, (u32, u32)>) -> Option<(u32, u32)> {
        if let Some(cid) = sk.curve_of.get(&("line".to_string(), handle as u16)) {
            if !cid.starts_with('l') {
                return None;
            }
            return cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))).copied();
        }
        proposed.get(&handle).copied()
    }

    fn valid_distance(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, dim: &Dim, proposed: &HashMap<u32, (u32, u32)>) -> bool {
        let lines: Vec<Option<(u32, u32)>> = dim.handles.iter().filter(|h| h.cls == "sgLineHandle").map(|h| line_of(sk, h.id, proposed)).collect();
        if lines.len() != 2 || lines.iter().any(Option::is_none) || lines[0] == lines[1] {
            return false;
        }
        let ((a, b), (c, d)) = (lines[0].unwrap(), lines[1].unwrap());
        let (pa, pb, pc, pd) = (p[&a], p[&b], p[&c], p[&d]);
        let (u, v) = ((pb.0 - pa.0, pb.1 - pa.1), (pd.0 - pc.0, pd.1 - pc.1));
        let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
        if lu == 0.0 || lv == 0.0 || (u.0 * v.1 - u.1 * v.0).abs() > 1e-9 * lu * lv {
            return false;
        }
        let distance = ((pc.0 - pa.0) * v.1 - (pc.1 - pa.1) * v.0).abs() / lv;
        (distance - dim.value.abs()).abs() < 1e-9
    }

    let mut p = sk.points.clone();
    p.entry(0).or_insert((0.0, 0.0));
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    let mut missing: Vec<u32> = sk.dims.iter().filter(|d| d.cls == "sgLLDist").flat_map(|d| &d.handles)
        .filter(|h| h.cls == "sgLineHandle" && !sk.curve_of.contains_key(&("line".to_string(), h.id as u16)))
        .map(|h| h.id).collect();
    missing.sort();
    missing.dedup();
    if missing.is_empty() {
        return;
    }

    let mut candidates: IndexMap<u32, Vec<(u32, u32)>> = IndexMap::new();
    for &hid in &missing {
        let mut orientations = Vec::new();
        let mut incidence: IndexMap<(u32, &'static str), Vec<u32>> = IndexMap::new();
        for relation in &sk.relations {
            for group in &relation.groups {
                if !group.iter().any(|h| h.cls == "line" && h.id == hid) {
                    continue;
                }
                if matches!(relation.kind, 4 | 5) && group.len() == 1 {
                    orientations.push(if relation.kind == 4 { "horizontal" } else { "vertical" });
                    continue;
                }
                if !matches!(relation.kind, 9 | 12 | 13) {
                    continue;
                }
                let points: Vec<u32> = group.iter().filter(|h| h.cls == "point").map(|h| h.id).collect();
                let others: Vec<&Handle> = group.iter().filter(|h| h.cls != "point").collect();
                for mode in ["offset", "direct", "position", "position1"] {
                    let mut resolved = Vec::new();
                    for &hid2 in &points {
                        let Some(pid) = point_option(hid2, mode, &p, &order) else {
                            resolved.clear();
                            break;
                        };
                        if relation.kind == 13 && !others.is_empty() && !others.iter().any(|h| on_curve(sk, &p, pid, &h.cls, h.id)) {
                            resolved.clear();
                            break;
                        }
                        resolved.push(pid);
                    }
                    if !resolved.is_empty() {
                        incidence.entry((hid, mode)).or_default().extend(resolved);
                    }
                }
            }
        }
        let mut found = Vec::new();
        let orientation_options = if orientations.is_empty() { vec![None] } else { orientations.iter().map(|o| Some(*o)).collect() };
        for orientation in orientation_options {
            for points in incidence.values() {
                let Some((a, b)) = make_candidate(points, orientation, &mut p, &mut sk.points) else { continue };
                let (pa, pb) = (p[&a], p[&b]);
                if hypot(pa, pb) < TOL {
                    continue;
                }
                let mut same = false;
                for &(oa, ob) in &found {
                    let (oa, ob) = (p[&oa], p[&ob]);
                    let cross = ((pb.0 - pa.0) * (ob.1 - oa.1) - (pb.1 - pa.1) * (ob.0 - oa.0)).abs();
                    let scale = hypot(pa, pb) * hypot(oa, ob);
                    let same_point = ((pa.0 - oa.0) * (ob.1 - oa.1) - (pa.1 - oa.1) * (ob.0 - oa.0)).abs() <= 1e-9 * hypot(oa, ob);
                    if scale > 0.0 && cross <= 1e-9 * scale && same_point {
                        same = true;
                        break;
                    }
                }
                if !same {
                    found.push((a, b));
                }
            }
        }
        if !found.is_empty() {
            candidates.insert(hid, found);
        }
    }

    let mut accepted: HashMap<u32, (u32, u32)> = HashMap::new();
    for (&hid, options) in &candidates {
        let uses: Vec<&Dim> = sk.dims.iter().filter(|d| {
            d.cls == "sgLLDist" && d.handles.iter().any(|h| h.cls == "sgLineHandle" && h.id == hid)
        }).collect();
        let other_missing = uses.iter().any(|d| {
            d.handles.iter().any(|h| h.cls == "sgLineHandle" && h.id != hid && candidates.contains_key(&h.id))
        });
        if other_missing {
            continue;
        }
        let valid: Vec<(u32, u32)> = options.iter().copied().filter(|line| {
            let proposed = HashMap::from([(hid, *line)]);
            uses.iter().all(|d| valid_distance(sk, &p, d, &proposed))
        }).collect();
        if valid.len() == 1 {
            accepted.insert(hid, valid[0]);
        }
    }
    let mut unresolved_pairs: Vec<(&Dim, Vec<u32>)> = Vec::new();
    for dim in &sk.dims {
        if dim.cls != "sgLLDist" {
            continue;
        }
        let pair: Vec<u32> = dim.handles.iter().filter(|h| h.cls == "sgLineHandle" && candidates.contains_key(&h.id)).map(|h| h.id).collect();
        if pair.len() == 2 {
            unresolved_pairs.push((dim, pair));
        }
    }
    for (_, pair) in &unresolved_pairs {
        let mut valid_pairs = Vec::new();
        for &a in &candidates[&pair[0]] {
            for &b in &candidates[&pair[1]] {
                let proposed = HashMap::from([(pair[0], a), (pair[1], b)]);
                // Independent pairs have their own dimensions. Check every
                // dimension involving either proposed reference, including
                // dimensions to already resolved lines.
                if sk.dims.iter().filter(|dim| dim.cls == "sgLLDist" && dim.handles.iter().any(|h|
                    h.cls == "sgLineHandle" && pair.contains(&h.id)))
                    .all(|dim| valid_distance(sk, &p, dim, &proposed)) {
                    valid_pairs.push(proposed);
                }
            }
        }
        if valid_pairs.len() == 1 {
            accepted.extend(valid_pairs.remove(0));
        }
    }

    let mut accepted: Vec<(u32, (u32, u32))> = accepted.into_iter().collect();
    accepted.sort_by_key(|(hid, _)| *hid);
    for (hid, (a, b)) in accepted {
        sk.lines.push((a, b));
        sk.construction.insert(sk.lines.len() - 1);
        sk.curve_of.insert(("line".into(), hid as u16), format!("l{}", sk.lines.len()));
    }
}

/// An arc's other possible centre: the mirror of the centre across the chord, kept where no line
/// meets the arc tangentially at either end (a tangency would settle it).
/// An arc whose centre, as read, leaves every line meeting it at a corner, where another point
/// of the sketch is as far from both its ends and makes every one of those lines tangent: that
/// point is its centre (see the Python).
pub fn tangent_centres(sk: &mut Sketch) {
    let p = sk.points.clone();
    let tangent = |e: u32, o: u32, cx: f64, cy: f64| -> bool {
        let (ux, uy) = (p[&o].0 - p[&e].0, p[&o].1 - p[&e].1);
        let (rx, ry) = (p[&e].0 - cx, p[&e].1 - cy);
        (ux * rx + uy * ry).abs() <= 1e-6 * ux.hypot(uy) * rx.hypot(ry)
    };
    let mut ids: Vec<u32> = p.keys().copied().collect();
    ids.sort();
    for n in 0..sk.arcs.len() {
        let (a, c, ctr) = sk.arcs[n];
        let mut meet: Vec<(u32, u32)> = Vec::new();
        for &(la, lb) in &sk.lines {
            for e in [a, c] {
                if e == la || e == lb {
                    meet.push((e, if e == la { lb } else { la }));
                }
            }
        }
        if meet.is_empty() || meet.iter().any(|&(e, o)| tangent(e, o, p[&ctr].0, p[&ctr].1)) {
            continue;
        }
        for &q in &ids {
            if q == a || q == c || q == ctr {
                continue;
            }
            let (qx, qy) = p[&q];
            let da = (p[&a].0 - qx).hypot(p[&a].1 - qy);
            let dc = (p[&c].0 - qx).hypot(p[&c].1 - qy);
            if da > TOL && (da - dc).abs() <= 1e-6 * da && meet.iter().all(|&(e, o)| tangent(e, o, qx, qy)) {
                sk.arcs[n] = (a, c, q);
                break;
            }
        }
    }
}

pub fn alternative_centres(sk: &mut Sketch) {
    let p = &sk.points;
    let mut alts = Vec::new();
    for (n, &(a, c, ctr)) in sk.arcs.iter().enumerate() {
        let ((ax, ay), (bx, by), (cx, cy)) = (p[&a], p[&c], p[&ctr]);
        let chord = (bx - ax).hypot(by - ay);
        if chord < TOL {
            continue;
        }
        let mut tangent = false;
        for &(la, lb) in &sk.lines {
            for e in [a, c] {
                if e == la || e == lb {
                    let o = if e == la { lb } else { la };
                    let (ux, uy) = (p[&o].0 - p[&e].0, p[&o].1 - p[&e].1);
                    let (rx, ry) = (p[&e].0 - cx, p[&e].1 - cy);
                    if (ux * rx + uy * ry).abs() <= 1e-6 * ux.hypot(uy) * rx.hypot(ry) {
                        tangent = true;
                    }
                }
            }
        }
        if tangent {
            continue;
        }
        let (dx, dy) = ((bx - ax) / chord, (by - ay) / chord);
        let t = (cx - ax) * dx + (cy - ay) * dy;
        let (fx, fy) = (ax + t * dx, ay + t * dy);
        let (mx, my) = (2.0 * fx - cx, 2.0 * fy - cy);
        if (mx - cx).hypot(my - cy) > TOL {
            alts.push((n, (mx, my)));
        }
    }
    for (n, m) in alts {
        sk.alt_centres.insert(n, m);
    }
}

/// Keep confirmed contours and their dimensions, with reference lines as construction and no
/// unrelated points. Repeated handles on a dimension are one reference.
pub fn select_sketch_loops(sk: &Sketch, loops: &[Vec<String>]) -> Sketch {
    let mut keep: HashSet<String> = loops.iter().flatten().cloned().collect();
    let mut p = sk.points.clone();
    p.entry(0).or_insert((0.0, 0.0));
    let mut contour_points = HashSet::new();
    for cid in &keep {
        if cid.starts_with('l') {
            if let Some(line) = cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) {
                contour_points.extend([line.0, line.1]);
            }
        } else if cid.starts_with('a') {
            if let Some(arc) = cid[1..].parse::<usize>().ok().and_then(|n| sk.arcs.get(n.saturating_sub(1))) {
                contour_points.extend([arc.0, arc.1, arc.2]);
            }
        } else if cid.starts_with('s') {
            if let Some(spline) = cid[1..].parse::<usize>().ok().and_then(|n| sk.splines.get(n.saturating_sub(1))) {
                contour_points.extend(spline);
            }
        } else if cid.starts_with('c') {
            if let Some(circle) = cid[1..].parse::<usize>().ok().and_then(|n| sk.circles.get(n.saturating_sub(1))) {
                contour_points.insert(circle.0);
            }
        }
    }
    let mut reference_lines = HashSet::new();
    for d in &sk.dims {
        if d.cls != "sgPntLineDist" {
            continue;
        }
        let mut seen = HashSet::new();
        let mut points: Vec<Vec<u32>> = Vec::new();
        for h in &d.handles {
            if h.cls != "sgPointHandle" || !seen.insert((h.cls.clone(), h.id)) {
                continue;
            }
            let mut options = Vec::new();
            if h.id == 0 {
                options.push(0);
            }
            for pid in [Some(h.id), h.id.checked_add(1)].into_iter().flatten() {
                if p.contains_key(&pid) && !options.contains(&pid) {
                    options.push(pid);
                }
            }
            points.push(options);
        }
        let mut curves = Vec::new();
        for h in &d.handles {
            let key = ("line".to_string(), h.id as u16);
            if h.cls == "sgLineHandle" && sk.curve_of.contains_key(&key) && !curves.contains(&key) {
                curves.push(key);
            }
        }
        for options in points {
            for pid in options {
                for curve in &curves {
                    let Some(cid) = sk.curve_of.get(curve) else { continue };
                    let Some(&(a, b)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) else { continue };
                    let (pa, pb) = (p[&a], p[&b]);
                    let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
                    let length = dx.hypot(dy);
                    let distance = if length > 0.0 { ((p[&pid].0 - pa.0) * dy - (p[&pid].1 - pa.1) * dx).abs() / length } else { -1.0 };
                    if (distance - d.value).abs() < 1e-9 {
                        let normal = (-dy / length, dx / length);
                        let projections: Vec<f64> = contour_points.iter().map(|pid| p[pid].0 * normal.0 + p[pid].1 * normal.1).collect();
                        let span = projections.iter().copied().reduce(f64::max).unwrap_or(0.0) - projections.iter().copied().reduce(f64::min).unwrap_or(0.0);
                        if keep.contains(cid) || (span - d.value.abs()).abs() < 1e-9 {
                            reference_lines.insert(cid.clone());
                        }
                    }
                }
            }
        }
    }
    let mut reference_curves = HashSet::new();
    for d in &sk.dims {
        if d.cls == "sgLLDist" || d.cls == "sgAnglDim" || d.cls == "sgPntLineDist" {
            for h in &d.handles {
                if h.cls == "sgLineHandle" {
                    if let Some(cid) = sk.curve_of.get(&("line".to_string(), h.id as u16)).filter(|cid| cid.starts_with('l')) {
                        reference_lines.insert(cid.clone());
                    }
                }
            }
        }
        if d.cls == "sgCircleDim" || d.cls == "sgPntLineDist" {
            // (an arc-centre-to-line dimension names both, so this is not an else)
            for h in &d.handles {
                if h.cls == "sgArcHandle" {
                    if let Some(cid) = sk.curve_of.get(&("arc".to_string(), h.id as u16)).filter(|cid| cid.starts_with('a') || cid.starts_with('c')) {
                        reference_curves.insert(cid.clone());
                    }
                }
            }
        }
    }
    // a relation's curves are kept too (as construction), so the clone can carry the
    // constraints; the selected loops alone stay profile geometry
    for rel in &sk.relations {
        for g in &rel.groups {
            for h in g {
                if h.cls == "line" {
                    if let Some(cid) = sk.curve_of.get(&("line".to_string(), h.id as u16)).filter(|cid| cid.starts_with('l')) {
                        reference_lines.insert(cid.clone());
                    }
                } else if h.cls == "arc" {
                    if let Some(cid) = sk.curve_of.get(&("arc".to_string(), h.id as u16)).filter(|cid| cid.starts_with('a') || cid.starts_with('c')) {
                        reference_curves.insert(cid.clone());
                    }
                }
            }
        }
    }
    let added_references: HashSet<String> = reference_lines.difference(&keep).cloned().collect();
    let added_curve_references: HashSet<String> = reference_curves.difference(&keep).cloned().collect();
    keep.extend(reference_lines.iter().cloned());
    keep.extend(reference_curves.iter().cloned());
    let mut out = sk.clone();
    out.point_order = if sk.point_order.is_empty() { sk.points.keys().copied().collect() } else { sk.point_order.clone() };
    let mut new_lines = HashMap::new();
    out.lines.clear();
    for (old, &(a, c)) in sk.lines.iter().enumerate() {
        if keep.contains(&format!("l{}", old + 1)) {
            new_lines.insert(old, out.lines.len());
            out.lines.push((a, c));
        }
    }
    out.construction = sk.construction.iter().filter_map(|old| new_lines.get(old).copied()).collect();
    for (old, new) in &new_lines {
        if added_references.contains(&format!("l{}", old + 1)) {
            out.construction.insert(*new);
        }
    }
    let arc_old: Vec<usize> = (0..sk.arcs.len()).filter(|n| keep.contains(&format!("a{}", n + 1))).collect();
    let circle_old: Vec<usize> = (0..sk.circles.len()).filter(|n| keep.contains(&format!("c{}", n + 1))).collect();
    out.arcs = arc_old.iter().map(|&n| sk.arcs[n]).collect();
    out.long_arcs = arc_old.iter().enumerate().filter_map(|(new, old)|
        sk.long_arcs.contains(old).then_some(new)).collect();
    out.circles = circle_old.iter().map(|&n| sk.circles[n]).collect();
    let spline_old: Vec<usize> = (0..sk.splines.len()).filter(|n| keep.contains(&format!("s{}", n + 1))).collect();
    out.splines = spline_old.iter().map(|&n| sk.splines[n].clone()).collect();
    out.spline_curves = spline_old.iter().filter_map(|&n| sk.spline_curves.get(n).cloned()).collect();
    out.construction_splines = spline_old.iter().enumerate().filter(|(_, n)| sk.construction_splines.contains(n)).map(|(new, _)| new).collect();
    out.construction_arcs = (0..arc_old.len()).filter(|&new| added_curve_references.contains(&format!("a{}", arc_old[new] + 1))).collect();
    out.construction_circles = (0..circle_old.len()).filter(|&new| added_curve_references.contains(&format!("c{}", circle_old[new] + 1))).collect();
    // (the arcs the segment records call construction, renumbered with the arcs kept)
    out.arc_construction = (0..arc_old.len()).filter(|&new| sk.arc_construction.contains(&arc_old[new])).collect();
    let mut renumbered = HashMap::new();
    for (old, new) in &new_lines {
        renumbered.insert(format!("l{}", old + 1), format!("l{}", new + 1));
    }
    let mut new = 0;
    for old in 0..sk.arcs.len() {
        if keep.contains(&format!("a{}", old + 1)) {
            new += 1;
            renumbered.insert(format!("a{}", old + 1), format!("a{new}"));
        }
    }
    new = 0;
    for old in 0..sk.circles.len() {
        if keep.contains(&format!("c{}", old + 1)) {
            new += 1;
            renumbered.insert(format!("c{}", old + 1), format!("c{new}"));
        }
    }
    for (new, old) in spline_old.iter().enumerate() {
        renumbered.insert(format!("s{}", old + 1), format!("s{}", new + 1));
    }
    out.curve_of = sk.curve_of.iter().filter_map(|(key, value)| renumbered.get(value).map(|v| (key.clone(), v.clone()))).collect();
    let allowed: HashSet<(String, u16)> = out.curve_of.keys().cloned().collect();
    let relevant = |groups: &[Vec<Handle>]| groups.iter().flatten().all(|h| h.cls == "point" || allowed.contains(&(h.cls.clone(), h.id as u16)));
    let candidate_relations: Vec<Relation> = sk.relations.iter().filter(|r| relevant(&r.groups)).cloned().collect();
    out.dims = Vec::new();
    for d in &sk.dims {
        let mut seen = HashSet::new();
        let handles: Vec<Handle> = d.handles.iter().filter(|h| seen.insert((*h).clone())).cloned().collect();
        let raw = handles.iter().map(|h| Handle {
            cls: match h.cls.as_str() {
                "sgPointHandle" => "point",
                "sgLineHandle" => "line",
                "sgArcHandle" => "arc",
                other => other,
            }.into(),
            id: h.id,
        }).collect::<Vec<_>>();
        if handles.is_empty() || relevant(&[raw]) {
            let mut dim = d.clone();
            dim.handles = handles;
            out.dims.push(dim);
        }
    }
    let mut used = HashSet::new();
    for &(a, b) in &out.lines {
        used.extend([a, b]);
    }
    for &(a, b, centre) in &out.arcs {
        used.extend([a, b, centre]);
    }
    used.extend(out.circles.iter().map(|c| c.0));
    used.extend(out.splines.iter().flatten().copied());
    let keep_point = |used: &mut HashSet<u32>, hid: u32| {
        if hid == 0 {
            used.insert(0);
        } else {
            used.extend([Some(hid), hid.checked_add(1)].into_iter().flatten().filter(|pid| p.contains_key(pid)));
        }
        for index in [Some(hid as usize), hid.checked_sub(1).map(|v| v as usize)].into_iter().flatten() {
            if let Some(pid) = out.point_order.get(index).filter(|pid| p.contains_key(*pid)) {
                used.insert(*pid);
            }
        }
    };
    for d in &out.dims {
        for h in &d.handles {
            if h.cls == "sgPointHandle" {
                keep_point(&mut used, h.id);
            }
        }
    }
    // a relation's points under every numbering reading (inert when kept; the writer's
    // unique-match discipline still decides which reading is written)
    for rel in &sk.relations {
        for g in &rel.groups {
            for h in g {
                if h.cls == "point" {
                    keep_point(&mut used, h.id);
                }
            }
        }
    }
    out.relations = Vec::new();
    for relation in candidate_relations {
        let mut kept = Vec::new();
        for group in relation.groups {
            let has_curve = group.iter().any(|h| h.cls != "point");
            let points: Vec<u32> = group.iter().filter(|h| h.cls == "point").filter_map(|h| h.id.checked_add(1)).filter(|pid| p.contains_key(pid)).collect();
            if has_curve || (!points.is_empty() && points.iter().all(|pid| used.contains(pid))) {
                kept.push(group);
                if has_curve {
                    used.extend(points);
                }
            }
        }
        if !kept.is_empty() {
            out.relations.push(Relation { kind: relation.kind, groups: kept });
        }
    }
    used.remove(&0);
    out.points.retain(|pid, _| used.contains(pid));
    out.offsets.clear();
    out
}

/// Recover a diameter dimension whose missing construction circle is fixed by two intersections.
pub fn recover_dimension_circles(sk: &mut Sketch) {
    let mut p = sk.points.clone();
    p.entry(0).or_insert((0.0, 0.0));
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    let point_options = |handle: u32, mode: &str| -> Vec<u32> {
        let pid = match mode {
            "offset" => handle.checked_add(1),
            "direct" => Some(handle),
            "position" => order.get(handle as usize).copied(),
            _ => handle.checked_sub(1).and_then(|h| order.get(h as usize).copied()),
        };
        pid.filter(|pid| p.contains_key(pid)).into_iter().collect()
    };
    fn arc_centre(sk: &Sketch, hid: u32) -> Option<u32> {
        let cid = sk.curve_of.get(&("arc".to_string(), hid as u16))?;
        if cid.starts_with('c') {
            cid[1..].parse::<usize>().ok().and_then(|n| sk.circles.get(n.saturating_sub(1))).map(|c| c.0)
        } else if cid.starts_with('a') {
            cid[1..].parse::<usize>().ok().and_then(|n| sk.arcs.get(n.saturating_sub(1))).map(|a| a.2)
        } else {
            None
        }
    }
    fn arc_radius(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, hid: u32) -> Option<f64> {
        let cid = sk.curve_of.get(&("arc".to_string(), hid as u16))?;
        if cid.starts_with('c') {
            cid[1..].parse::<usize>().ok().and_then(|n| sk.circles.get(n.saturating_sub(1))).map(|c| c.1)
        } else if cid.starts_with('a') {
            cid[1..].parse::<usize>().ok().and_then(|n| sk.arcs.get(n.saturating_sub(1))).map(|&(a, _b, centre)| {
                let (pa, pc) = (p[&a], p[&centre]);
                (pa.0 - pc.0).hypot(pa.1 - pc.1)
            })
        } else {
            None
        }
    }
    for dim in sk.dims.clone() {
        if dim.cls != "sgCircleDim" || !sk.diameter_names.contains(&dim.name) || dim.handles.len() != 1 || dim.handles[0].cls != "sgArcHandle" {
            continue;
        }
        let hid = dim.handles[0].id;
        if sk.curve_of.contains_key(&("arc".to_string(), hid as u16)) {
            continue;
        }
        let mut points = Vec::new();
        for relation in &sk.relations {
            if relation.kind != 13 {
                continue;
            }
            for group in &relation.groups {
                if !group.iter().any(|h| h.cls == "arc" && h.id == hid) {
                    continue;
                }
                let others: Vec<u32> = group.iter().filter(|h| h.cls == "arc" && h.id != hid && sk.curve_of.contains_key(&("arc".to_string(), h.id as u16))).map(|h| h.id).collect();
                if others.len() != 1 {
                    continue;
                }
                let (Some(radius), Some(centre)) = (arc_radius(sk, &p, others[0]), arc_centre(sk, others[0])) else { continue };
                for point_handle in group.iter().filter(|h| h.cls == "point") {
                    for mode in ["offset", "direct", "position", "position1"] {
                        let options = point_options(point_handle.id, mode);
                        if options.len() != 1 {
                            continue;
                        }
                        let pid = options[0];
                        let (pa, pc) = (p[&pid], p[&centre]);
                        if ((pa.0 - pc.0).hypot(pa.1 - pc.1) - radius).abs() < 1e-9 {
                            points.push(pid);
                            break;
                        }
                    }
                }
            }
        }
        points.sort_unstable();
        points.dedup();
        if points.len() != 2 {
            continue;
        }
        let (pa, pb) = (p[&points[0]], p[&points[1]]);
        let centre = ((pa.0 + pb.0) / 2.0, (pa.1 + pb.1) / 2.0);
        let radius = (pa.0 - pb.0).hypot(pa.1 - pb.1) / 2.0;
        let centre_pid = p.iter().find(|(_, point)| (point.0 - centre.0).hypot(point.1 - centre.1) < 1e-12).map(|(pid, _)| *pid);
        if centre_pid.is_none() || (2.0 * radius - dim.value.abs()).abs() >= 1e-9 {
            continue;
        }
        if points.iter().any(|pid| {
            let point = p[pid];
            ((point.0 - centre.0).hypot(point.1 - centre.1) - radius).abs() >= 1e-9
        }) {
            continue;
        }
        sk.circles.push((centre_pid.unwrap(), radius));
        sk.construction_circles.insert(sk.circles.len() - 1);
        sk.curve_of.insert(("arc".to_string(), hid as u16), format!("c{}", sk.circles.len()));
    }
}

/// The sketch with the arcs in `flips` turned about their alternative centre.
pub fn with_centres(sk: &Sketch, flips: &[usize]) -> Sketch {
    let mut s2 = sk.clone();
    for &n in flips {
        if let Some(&m) = sk.alt_centres.get(&n) {
            let pid = 10_000_000 + n as u32; // a point of its own (no record holds the true centre)
            s2.points.insert(pid, m);
            let (a, c, _) = s2.arcs[n];
            s2.arcs[n] = (a, c, pid);
        }
    }
    s2
}

/// The next point record's `FF FF 1F 00` (older files: `FF FF 07 00`) in `b[lo..hi]`.
fn find_point_mark(b: &[u8], lo: usize, hi: usize) -> Option<usize> {
    let mut from = lo;
    while let Some(i) = find_in(b, &[0xff, 0xff], from, hi) {
        if i + 4 <= hi && matches!(b[i + 2], 0x07 | 0x1f) && b[i + 3] == 0 {
            return Some(i);
        }
        from = i + 1;
    }
    None
}

/// Construction lines, from the sketch's segment records (see the Python for the layout). Used
/// only when at least half of a sketch's normal records, and at least two, give the ends of a
/// line or arc already read.
/// Returns the records read and how many ids theirs run ahead of the handles' (0 or 1).
fn read_segments(b: &[u8], sk: &mut Sketch, s: usize, e: usize, partial: &IndexMap<u16, Vec<u32>>, old: bool) -> (Vec<(u32, u32, u32, u16)>, u32) {
    // pre-2015 (F-039): the two references are positions in the point-record list, not `id - 1`.
    let pos2id: Option<Vec<Option<u32>>> = if old {
        let pts: Vec<u32> = entities(b, s, e)
            .into_iter()
            .filter_map(|x| if let Ent::P(id, ..) = x { Some(id) } else { None })
            .collect();
        let mut first: HashMap<u32, usize> = HashMap::new();
        for (n, &id) in pts.iter().enumerate() {
            first.entry(id).or_insert(n);
        }
        Some(
            (0..pts.len())
                .map(|n| if pts[n] != 0xFFFF_FFFF && first[&pts[n]] == n { Some(pts[n]) } else { None })
                .collect(),
        )
    } else {
        None
    };
    let mut segs: Vec<(u32, u32, u32, u16)> = Vec::new();
    let mut from = s;
    while let Some(i) = find_in(b, &[0xff, 0xff, 0x1f, 0x00], from, e) {
        from = i + 1;
        if i < s + 4 {
            continue;
        }
        let cid = u32_at(b, i - 4);
        if cid > 0xFFFF {
            continue;
        }
        let Some(j) = find_in(b, &[0xf0, 0x3f], i, i + 80) else { continue };
        let k = j + 2 + if b.get(j + 2..j + 10) == Some(&[0u8; 8][..]) { 8 } else { 0 };
        if (b.get(j + 2..j + 4) == Some(&[0x1e, 0x00][..]) || b.get(j + 10..j + 12) == Some(&[0x1e, 0x00][..])) && !curve_starts_at_30(b, k) {
            continue; // a point record
        }
        if k + 6 > b.len() {
            continue;
        }
        let (a, c, flag) = (u16_at(b, k) as usize, u16_at(b, k + 2) as usize, u16_at(b, k + 4));
        if let Some(p2i) = &pos2id {
            if a >= p2i.len() || c >= p2i.len() {
                continue;
            }
            let (Some(pa), Some(pc)) = (p2i[a], p2i[c]) else { continue };
            segs.push((cid, pa, pc, flag));
        } else {
            segs.push((cid, a as u32 + 1, c as u32 + 1, flag));
        }
    }
    if std::env::var_os("SW2SC_TRACE_SKETCH").is_some() {
        eprintln!("seg {}: {:?}", sk.name, segs);
    }
    let key2 = |x: u32, y: u32| if x <= y { (x, y) } else { (y, x) };
    let pairs: HashSet<(u32, u32)> = sk.lines.iter().map(|l| key2(l.0, l.1)).chain(sk.arcs.iter().map(|a| key2(a.0, a.1))).collect();
    let normal: Vec<(u32, u32)> = segs.iter().filter(|x| x.3 == 1).map(|x| key2(x.1, x.2)).collect();
    let good = normal.iter().filter(|pr| pairs.contains(pr)).count();
    if good < 2 || 2 * good < normal.len() {
        return (segs, 0);
    }
    // a construction record (flag 0) whose ends are those of a curve read, and no record says
    // otherwise, makes it construction: the curve ids of the records don't always match the
    // handles' (an arc slot's centre arc and the lines to its ends, one id later)
    let constr: HashSet<(u32, u32)> = segs.iter().filter(|x| x.3 == 0 && x.1 != x.2).map(|x| key2(x.1, x.2)).filter(|pr| !normal.contains(pr)).collect();
    for (n, l) in sk.lines.iter().enumerate() {
        if constr.contains(&key2(l.0, l.1)) {
            sk.construction.insert(n);
        }
    }
    for (n, a) in sk.arcs.iter().enumerate() {
        if constr.contains(&key2(a.0, a.1)) {
            sk.arc_construction.insert(n);
        }
    }
    if pos2id.is_some() {
        // pre-2015: match a record to an already-read line by its end points, not its curve id
        // (segment and point-handle curve ids are numbered apart here).
        let mut by_pair: HashMap<(u32, u32), usize> =
            sk.lines.iter().enumerate().map(|(n, l)| (key2(l.0, l.1), n)).collect();
        let mut used: HashSet<u16> = HashSet::new();
        for &(cid, a, c, flag) in &segs {
            if a == c || !sk.points.contains_key(&a) || !sk.points.contains_key(&c) || hypot(sk.points[&a], sk.points[&c]) < TOL {
                continue;
            }
            let pr = key2(a, c);
            if let Some(&n) = by_pair.get(&pr) {
                if flag == 0 {
                    sk.construction.insert(n);
                }
                continue;
            }
            let hit = partial
                .iter()
                .find(|(h, ps)| !used.contains(*h) && ps.iter().all(|x| *x == a || *x == c))
                .map(|(h, ps)| (*h, ps.len()));
            if hit.is_none() && flag != 0 {
                continue; // a normal line the point handles did not read; the handles are the source
            }
            sk.lines.push((a, c));
            by_pair.insert(pr, sk.lines.len() - 1);
            let key = ("line".to_string(), cid as u16);
            if !sk.curve_of.contains_key(&key) {
                // (don't overwrite a point handle's curve id)
                sk.curve_of.insert(key, format!("l{}", sk.lines.len()));
            }
            if let Some((h, n)) = hit {
                let gone = format!("line {h} has {n} end points");
                sk.problems.retain(|p| *p != gone);
                used.insert(h);
            }
            if flag == 0 {
                sk.construction.insert(sk.lines.len() - 1);
            }
        }
        return (segs, 0);
    }
    // the records' curve ids can run one ahead of the handles' (seen: record 1 the handles' line
    // 0): where more records give the ends of the line one id before than of their own, they
    // only say which lines are construction, by that id (their points aren't the sketch's
    // either, and the line a construction record names may be one read with one end)
    let ends_of = |cid: u32| -> Option<(u32, u32)> {
        let cur = sk.curve_of.get(&("line".to_string(), u16::try_from(cid).ok()?))?;
        let n: usize = cur.strip_prefix('l')?.parse().ok()?;
        sk.lines.get(n.checked_sub(1)?).map(|l| key2(l.0, l.1))
    };
    let hits = |off: u32| segs.iter().filter(|x| x.3 == 1 && x.0 >= off && ends_of(x.0 - off) == Some(key2(x.1, x.2))).count();
    if hits(1) > hits(0) {
        let marks: Vec<usize> = segs
            .iter()
            .filter(|x| x.3 == 0 && x.0 >= 1 && !segs.iter().any(|y| y.0 == x.0 && y.3 != 0))
            .filter_map(|x| sk.curve_of.get(&("line".to_string(), (x.0 - 1) as u16)))
            .filter_map(|cur| cur.strip_prefix('l').and_then(|n| n.parse::<usize>().ok()))
            .map(|n| n - 1)
            // a line whose ends a normal record gives is drawn, whatever id it has
            .filter(|n| sk.lines.get(*n).is_some_and(|l| !normal.contains(&key2(l.0, l.1))))
            .collect();
        sk.construction.extend(marks);
        return (segs, 1);
    }
    for &(cid, a, c, flag) in &segs {
        if a == c || !sk.points.contains_key(&a) || !sk.points.contains_key(&c) || hypot(sk.points[&a], sk.points[&c]) < TOL {
            continue;
        }
        let key = ("line".to_string(), cid as u16);
        if let Some(cur) = sk.curve_of.get(&key).cloned() {
            let n: usize = cur[1..].parse::<usize>().unwrap_or(1) - 1;
            if flag == 0 && cur.starts_with('l') && key2(sk.lines[n].0, sk.lines[n].1) == key2(a, c) {
                sk.construction.insert(n);
            }
            continue;
        }
        if let Some(pp) = partial.get(&(cid as u16)) {
            if pp.iter().all(|x| *x == a || *x == c) {
                sk.lines.push((a, c));
                sk.curve_of.insert(key, format!("l{}", sk.lines.len()));
                let gone = format!("line {cid} has {} end points", pp.len());
                sk.problems.retain(|pr| *pr != gone);
                if flag == 0 {
                    sk.construction.insert(sk.lines.len() - 1);
                }
                continue;
            }
        }
        if flag != 0 || sk.lines.iter().any(|l| key2(l.0, l.1) == key2(a, c)) {
            continue;
        }
        sk.lines.push((a, c));
        sk.construction.insert(sk.lines.len() - 1);
        sk.curve_of.insert(key, format!("l{}", sk.lines.len()));
    }
    (segs, 0)
}

const DIM_CLASSES: [&str; 9] = [
    "sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist", "sgCircleDim", "sgPntLineDist", "sgLLDist", "sgAnglDim",
    "sgSkOffsetDim",
    // the offset dimension's name in older files (kept as `sgSkOffsetDim`)
    "sgOffsetDim",
];

/// The value of a dimension's parameter record starting at s (see the Python for the layout), in
/// metres or radians.
pub fn param_value(b: &[u8], s: usize) -> Option<f64> {
    let mut i = find_in(b, &[0xff, 0xfe, 0xff], s, s + 16)?;
    i += 4 + 2 * *b.get(i + 3)? as usize + 8;
    if b.get(i..i + 4) != Some(&[0xff; 4][..]) {
        return None;
    }
    // The older layout (SolidWorks 2012) has 4 zero bytes fewer. Three zero bytes and the parameter's
    // own number follow the value in both; a round value starts with zero bytes, and then only the
    // place of that number tells them apart. A number of copies in the newer layout has its u32 where
    // the older one has the double's exponent.
    if let Some(v) = b.get(i + 4..i + 25) {
        let zero = |r: std::ops::Range<usize>| v[r].iter().all(|x| *x == 0);
        if zero(0..6) && zero(10..13) && !zero(13..17) && zero(17..21) && (v[9] != 0 || zero(6..10)) {
            return Some(f64_at(b, i + 6));
        }
    }
    let mut j = i + 8;
    if b.get(j..j + 3) == Some(&[0xff, 0xfe, 0xff][..]) {
        j += 4 + 2 * *b.get(j + 3)? as usize;
    }
    if b.get(j..j + 2) == Some(&[0, 0][..]) && j + 10 <= b.len() {
        return Some(f64_at(b, j + 2));
    }
    // saved by SolidWorks 2012: `FF FF FF FF`, 2 zero bytes and the double (see the Python)
    if b.get(i + 4..i + 6) == Some(&[0, 0][..]) && i + 14 <= b.len() {
        return Some(f64_at(b, i + 6));
    }
    None
}

/// The sketch's parameters that hold a number of copies, by name: the record of `param_value` with
/// a u32 where a size has its double, and 3 more zero bytes. The last record is current.
fn whole_numbers(b: &[u8], s: usize, e: usize) -> IndexMap<String, u32> {
    let e = e.min(b.len());
    let mut out = IndexMap::new();
    for (j, nm) in parameter_records(b, s, e) {
        out.shift_remove(&nm);
        let mut i = j + 4 + 2 * b[j + 3] as usize + 8;
        if b.get(i..i + 8) != Some(&[0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]) { continue; }
        i += 8;
        if b.get(i..i + 3) == Some(&[0xff, 0xfe, 0xff]) {
            let Some(&n) = b.get(i + 3) else { continue };
            i += 4 + 2 * n as usize;
        }
        if i + 9 <= e && b[i..i + 2] == [0; 2] && b[i + 6..i + 9] == [0; 3] {
            let n = u32_at(b, i + 2);
            if (2..=500).contains(&n) { out.insert(nm, n); }
        }
    }
    out
}

fn rel_head() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s-u)([\x00-\xff])\x00\x00\x00[\x02\x03]\x00[\x00\x01]\x00(?:\x00\x00){1,2}\xfe\xff\x00\x00").unwrap())
}

fn handle_re(short: bool) -> &'static Regex {
    static R: OnceLock<[Regex; 2]> = OnceLock::new();
    &R.get_or_init(|| [
        Regex::new(r"(?s-u)([\x00-\xff][\x80-\xff])([\x00-\xff]{2})\xff\xff\xff\xff\x00\x00\x00\x00").unwrap(),
        Regex::new(r"(?s-u)([\x00-\xff][\x80-\xfe]|\xff\xff)([\x00-\xff]{2})\xff\xff\xff\xff").unwrap(),
    ])[short as usize]
}

/// Whether references in these records are 8 bytes, `<class tag> <u16 id> FF FF FF FF`, as files
/// saved by SolidWorks 2012 have them. Later ones add 4 zero bytes. Told by where two follow each
/// other, as the two operands of a dimension or the curves through a point do; a sketch without
/// such a pair (circles alone) goes by the rest of the file, as no file mixes the two.
fn short_handles(b: &[u8], s: usize, e: usize) -> bool {
    static R: OnceLock<[Regex; 2]> = OnceLock::new();
    let [two, two_short] = R.get_or_init(|| [
        Regex::new(r"(?s-u)(?:[\x00-\xff][\x80-\xfe][\x00-\xff]{2}\xff{4}\x00{4}){2}").unwrap(),
        Regex::new(r"(?s-u)(?:[\x00-\xff][\x80-\xfe][\x00-\xff]{2}\xff{4}){2}").unwrap(),
    ]);
    let Some(r) = b.get(s..e.min(b.len())) else { return false };
    !two.is_match(r) && (two_short.is_match(r) || !two.is_match(b) && two_short.is_match(b))
}

/// Whether a reference of the given size starts at k: a class tag, a number and its filling.
fn handle_at(b: &[u8], k: usize, short: bool) -> bool {
    b[k + 1] & 0x80 != 0 && b[k + 4..k + 8] == [0xff; 4] && if short { b[k + 1] != 0xff } else { b[k + 8..k + 12] == [0; 4] }
}

pub(super) fn parameter_records(b: &[u8], s: usize, e: usize) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut from = s;
    while let Some(j) = find_in(b, &[0xff, 0xfe, 0xff], from, e) {
        from = j + 1;
        let Some(&ln) = b.get(j + 3) else { continue };
        if !(1..=32).contains(&ln) || j + 4 + 2 * ln as usize > b.len() {
            continue;
        }
        let nm = utf16(&b[j + 4..j + 4 + 2 * ln as usize]);
        if nm.starts_with('D') && nm.len() > 1 && nm[1..].bytes().all(|c| c.is_ascii_digit()) {
            out.push((j, nm));
        }
    }
    out
}

fn legacy_dimension_refs(b: &[u8], tags: &Tags, j: usize, end: usize) -> Option<[(String, u16); 2]> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"(?-u)((?:[\x00-\xff][\x80-\xfe][\x00-\xff]{2}\xff\xff\xff\xff){2})\x01\x00\x01\x00\x01\x00\x00\x00\x00\x00").unwrap());
    let end = end.min(j.saturating_add(110)).min(b.len());
    if j >= end { return None; }
    let m = re.captures(&b[j..end])?.get(1)?;
    let at = j + m.start();
    Some([(tags.get(&(u16_at(b, at) as u32))?.clone(), u16_at(b, at + 2)),
          (tags.get(&(u16_at(b, at + 8) as u32))?.clone(), u16_at(b, at + 10))])
}

fn legacy_dimension_points(b: &[u8], tags: &Tags, j: usize, end: usize,
                           raw: &[(u32, f64, f64, bool)], order: &[u32],
                           points: &IndexMap<u32, (f64, f64)>, cls: &str, value: f64) -> Vec<Handle> {
    // Older dimensions store two 8-byte references and a flag trailer. The
    // point records and measured distance must both corroborate their positions.
    let Some(refs) = legacy_dimension_refs(b, tags, j, end) else { return Vec::new() };
    let mut ids = Vec::new();
    for (kind, id) in refs {
        if !matches!(kind.as_str(), "sgSketch" | "sgPointHandle") {
            return Vec::new();
        }
        let h = id as usize;
        let Some(&(pid, x, y, true)) = raw.get(h) else { return Vec::new() };
        let positions: Vec<_> = order.iter().enumerate().filter(|(_, q)| {
            **q == pid && points.get(*q).is_some_and(|p| (p.0 - x).hypot(p.1 - y) < 1e-12)
        }).map(|(i, _)| i).collect();
        if positions.len() != 1 { return Vec::new(); }
        ids.push(positions[0]);
    }
    let (a, c) = (points[&order[ids[0]]], points[&order[ids[1]]]);
    let (dx, dy) = (c.0 - a.0, c.1 - a.1);
    let measure = match cls { "sgPntPntDist" => dx.hypot(dy), "sgPntPntHorDist" => dx.abs(), _ => dy.abs() };
    if !((measure - value).abs() < 1e-9) { return Vec::new(); }
    ids.into_iter().map(|i| Handle { cls: "sgPointHandle".into(), id: i as u32 }).collect()
}

fn legacy_dimension_lines(b: &[u8], tags: &Tags, j: usize, end: usize,
                          raw: &[(u32, f64, f64, bool)], order: &[u32],
                          sk: &Sketch, cls: &str, value: f64) -> Vec<Handle> {
    let Some(refs) = legacy_dimension_refs(b, tags, j, end) else { return Vec::new() };
    for records in [false, true] {
        let lines = |h: u16| {
            let mut found = [Some(h), h.checked_add(1)].into_iter().flatten().filter_map(|id| {
                let cid = sk.curve_of.get(&("line".into(), id))?;
                let n = cid.strip_prefix('l')?.parse::<usize>().ok()?.checked_sub(1)?;
                let &(a, c) = sk.lines.get(n)?;
                let key = if records { format!("{}:{}", a.min(c), a.max(c)) } else { cid.clone() };
                Some((id, key, *sk.points.get(&a)?, *sk.points.get(&c)?))
            }).collect::<Vec<_>>();
            // Curve records have a separate id space. Keep the record id for the
            // writer's dimension-only pass, which materialises its saved endpoints.
            if let Some(&(a, c, None)) = if records { sk.srec_geom.get(&("line".into(), h)) } else { None } {
                if a != c {
                    if let (Some(&pa), Some(&pc)) = (sk.points.get(&a), sk.points.get(&c)) {
                        found.push((h, format!("{}:{}", a.min(c), a.max(c)), pa, pc));
                    }
                }
            }
            found
        };
        let mut matches: Vec<(String, Vec<Handle>)> = Vec::new();
        if cls == "sgLLDist" && refs.iter().all(|(k, _)| k == "sgLineHandle") {
            for (h1, c1, a, b1) in lines(refs[0].1) {
                for (h2, c2, c, d) in lines(refs[1].1) {
                    let (u, v) = ((b1.0-a.0, b1.1-a.1), (d.0-c.0, d.1-c.1));
                    let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
                    if c1 == c2 || lu == 0.0 || lv == 0.0 || (u.0*v.1-u.1*v.0).abs() > 1e-9*lu*lv { continue; }
                    let distance = ((a.0-c.0)*v.1-(a.1-c.1)*v.0).abs()/lv;
                    let key = format!("{c1}:{c2}");
                    if (distance-value.abs()).abs() < 1e-9 && !matches.iter().any(|(k, _)| *k == key) {
                        matches.push((key, vec![Handle { cls: "sgLineHandle".into(), id: h1 as u32 },
                                              Handle { cls: "sgLineHandle".into(), id: h2 as u32 }]));
                    }
                }
            }
        } else if cls == "sgPntLineDist" && matches!(refs[0].0.as_str(), "sgSketch" | "sgPointHandle") && refs[1].0 == "sgLineHandle" {
            let Some(&(pid, x, y, true)) = raw.get(refs[0].1 as usize) else { return Vec::new() };
            let positions: Vec<_> = order.iter().enumerate().filter(|(_, q)| {
                **q == pid && sk.points.get(*q).is_some_and(|p| (p.0-x).hypot(p.1-y) < 1e-12)
            }).map(|(i, _)| i).collect();
            if positions.len() != 1 { return Vec::new(); }
            let pos = positions[0];
            let p = sk.points[&order[pos]];
            for (id, cid, a, c) in lines(refs[1].1) {
                let (dx, dy) = (c.0-a.0, c.1-a.1);
                let length = dx.hypot(dy);
                let distance = if length > 0.0 { ((p.0-a.0)*dy-(p.1-a.1)*dx).abs()/length } else { -1.0 };
                if (distance-value).abs() < 1e-9 && !matches.iter().any(|(k, _)| *k == cid) {
                    matches.push((cid, vec![Handle { cls: "sgPointHandle".into(), id: pos as u32 },
                                            Handle { cls: "sgLineHandle".into(), id: id as u32 }]));
                }
            }
        }
        if !matches.is_empty() {
            return if matches.len() == 1 { matches.pop().unwrap().1 } else { Vec::new() };
        }
    }
    Vec::new()
}

pub(super) fn dimension_handles(b: &[u8], tags: &Tags, j: usize, end: usize, parameters: &[(usize, String)], short: bool) -> Vec<Handle> {
    let size = if short { 8 } else { 12 };
    let mut end = parameters.iter().filter(|(at, _)| *at > j).map(|(at, _)| *at).min().unwrap_or(end).min(end).min(b.len());
    if j < end {
        if let Some(m) = rel_head().find(&b[j..end]) {
            end = j + m.start();
        }
    }
    let mut handles = Vec::new();
    let mut k = j;
    while k + size <= end && k + size <= b.len() {
        if handle_at(b, k, short) {
            let mut cname = tags.get(&(u16_at(b, k) as u32)).cloned().unwrap_or_default();
            if cname == "moOriginProfileFeature_c" {
                cname = "sgPointHandle".into();
            }
            handles.push(Handle { cls: cname, id: u16_at(b, k + 2) as u32 });
            k += size;
        } else {
            if !handles.is_empty() {
                break;
            }
            k += 1;
        }
    }
    handles
}

/// The first run of handles from j, (class tag, number), where it is a run of two.
fn two_handles(b: &[u8], j: usize, end: usize, short: bool) -> Vec<(u32, u32)> {
    let (mut out, mut k, size) = (Vec::new(), j, if short { 8 } else { 12 });
    while k + size <= end.min(b.len()) {
        if handle_at(b, k, short) {
            out.push((u16_at(b, k) as u32, u16_at(b, k + 2) as u32));
            k += size;
        } else if !out.is_empty() {
            break;
        } else {
            k += 1;
        }
    }
    if out.len() == 2 { out } else { Vec::new() }
}

/// The class of distance or angle that is exactly v between the points and lines at these places
/// in the sketch's own lists of records.
fn measured_as(sk: &Sketch, operands: &[Handle], v: f64) -> Option<&'static str> {
    type P = (f64, f64);
    let v = v.abs();
    let (mut points, mut lines): (Vec<P>, Vec<(P, P, bool)>) = (Vec::new(), Vec::new());
    for h in operands {
        if h.cls == "sgLineHandle" {
            let (a, c, _, axis) = sk.record_lines.get(h.id as usize).copied().flatten()?;
            let (a, c) = (*sk.points.get(&a)?, *sk.points.get(&c)?);
            if (a.0 - c.0).hypot(a.1 - c.1) < 1e-9 { return None; }
            lines.push((a, c, axis));
        } else {
            points.push(*sk.points.get(&sk.raw_point_ids.get(h.id as usize).copied().flatten()?)?);
        }
    }
    let off = |p: P, line: &(P, P, bool)| {
        let &((ax, ay), (bx, by), axis) = line;
        let d = ((p.0 - ax) * (by - ay) - (p.1 - ay) * (bx - ax)).abs() / (bx - ax).hypot(by - ay);
        (d - v).abs() < 1e-9 || axis && (2.0 * d - v).abs() < 1e-9
    };
    match (&points[..], &lines[..]) {
        ([p, q], []) => {
            let (dx, dy) = ((p.0 - q.0).abs(), (p.1 - q.1).abs());
            [("sgPntPntDist", dx.hypot(dy)), ("sgPntPntHorDist", dx), ("sgPntPntVertDist", dy)]
                .into_iter().find(|(_, d)| (d - v).abs() < 1e-9).map(|(cls, _)| cls)
        }
        ([p], [line]) => off(*p, line).then_some("sgPntLineDist"),
        ([], [one, two]) => {
            if off(one.0, two) && off(one.1, two) || off(two.0, one) && off(two.1, one) { return Some("sgLLDist"); }
            let way = |l: &(P, P, bool)| (l.1 .1 - l.0 .1).atan2(l.1 .0 - l.0 .0);
            let turn = way(one) - way(two);
            let pi = std::f64::consts::PI;
            [turn - v, -turn - v].into_iter().any(|x| (x - pi * (x / pi).round()).abs() < 1e-9).then_some("sgAnglDim")
        }
        _ => None,
    }
}

/// A dimension's operands with each circle or arc, named by its place among their records, taken by
/// its centre; two with one centre stay, where v is the gap between them. None where it names a
/// circle not read, or two with one centre measure something else.
fn circles_apart(sk: &Sketch, operands: &[Handle], v: f64) -> Option<Vec<Handle>> {
    let rings = operands.iter().filter(|h| h.cls == "sgArcHandle")
        .map(|h| sk.record_circles.get(h.id as usize).copied().flatten()).collect::<Option<Vec<_>>>()?;
    let apart = |a: u32, b: u32| (sk.points[&a].0 - sk.points[&b].0).hypot(sk.points[&a].1 - sk.points[&b].1);
    if let [(c, q, _), (c2, q2, _)] = rings[..] {
        if apart(c, c2) < 1e-9 {
            return (((apart(c, q) - apart(c2, q2)).abs() - v.abs()).abs() < 1e-9).then(|| operands.to_vec());
        }
    }
    let mut centres = rings.iter().map(|r| sk.raw_point_ids.iter().position(|id| *id == Some(r.0)).unwrap() as u32);
    Some(operands.iter().map(|h| if h.cls != "sgArcHandle" { h.clone() } else {
        Handle { cls: "sgPointHandle".into(), id: centres.next().unwrap() }
    }).collect())
}

/// Newer files keep a dimension's earlier states: a run of parameter records under one name, each
/// with the two handles it had, the last one current. The class number before a record is not
/// always known, so what the last one measures tells its class. Only for a sketch where more of
/// them measure exactly than not; there one that does not is kept, unread, over an earlier state.
/// A number of copies has the same record: read as a size it is next to nothing, and could seem to
/// measure two points in line.
fn current_dimensions(b: &[u8], tags: &Tags, sk: &mut Sketch, s: usize, e: usize) {
    let e = e.min(b.len());
    let parameters = parameter_records(b, s, e);
    let mut last: IndexMap<&str, usize> = IndexMap::new();
    for (n, (_, nm)) in parameters.iter().enumerate().filter(|(_, p)| !sk.counts.contains_key(&p.1)) { last.insert(nm, n); }
    let (mut read, mut right, mut measured) = (Vec::new(), 0, Vec::new());
    for (nm, n) in last {
        let j = parameters[n].0;
        let end = parameters.get(n + 1).map_or(e, |p| p.0).min(j + 400);
        if j < s + 10 || b[j - 8..j - 4] != [0; 4] { continue; }
        let handles = two_handles(b, j, end, sk.short_handles);
        let Some(v) = param_value(b, j - 2).filter(|v| *v != 0.0 && v.is_finite()) else { continue };
        if handles.is_empty() { continue; }
        let mut operands: Vec<Handle> = handles.iter().map(|&(tag, id)| Handle {
            cls: tags.get(&tag).filter(|c| matches!(c.as_str(), "sgLineHandle" | "sgArcHandle")).cloned().unwrap_or_else(|| "sgPointHandle".into()), id,
        }).collect();
        operands.sort_by_key(|h| h.cls == "sgLineHandle");
        let apart = circles_apart(sk, &operands, v);
        let cls = apart.as_ref().and_then(|on| if on[0].cls == "sgArcHandle" { Some("sgPntPntDist") } else { measured_as(sk, on, v) });
        right += cls.is_some() as usize;
        if let (Some(cls), Some(on)) = (cls, apart) {
            measured.push(Dim { name: nm.to_string(), cls: cls.into(), value: v, handles: on });
        }
        let guess = ["sgPntPntDist", "sgPntLineDist", "sgLLDist"][operands.iter().filter(|h| h.cls == "sgLineHandle").count()];
        read.push(Dim { name: nm.to_string(), cls: cls.unwrap_or(guess).into(), value: v, handles: operands });
    }
    if 2 * right <= read.len() { return; }
    sk.measured = measured;
    for dim in read {
        match sk.dims.iter_mut().find(|d| d.name == dim.name) {
            None => sk.dims.push(dim),
            Some(old) if (old.value.abs() - dim.value.abs()).abs() > 1e-9 => *old = dim,
            _ => {}
        }
    }
}

/// Whether a value (metres or radians) is the one SolidWorks shows, as far as that is rounded: a
/// text with a degree sign is an angle, any other a length in the unit (as mm).
fn shown_as(text: &str, value: f64, unit: f64) -> bool {
    static R: OnceLock<[regex::Regex; 2]> = OnceLock::new();
    let [other, number] = R.get_or_init(|| [regex::Regex::new(r"<[^>]*>|[0-9]+ ?[xX] ").unwrap(), regex::Regex::new(r"[0-9]*[.,]?[0-9]+").unwrap()]);
    let value = if text.contains('°') { value.to_degrees() } else { value * 1000.0 / unit }.abs();
    number.find_iter(&other.replace_all(text, " ")).any(|m| {
        let digits = m.as_str().replace(',', ".");
        let places = digits.split_once('.').map_or(0, |(_, part)| part.len() as i32);
        let shown: f64 = digits.parse().unwrap_or(0.0);
        shown != 0.0 && (value - shown).abs() <= 0.5001 * 10f64.powi(-places) + 1e-9
    })
}

/// The unit SolidWorks shows the file's lengths in, as mm: the one in which most of the shown
/// lengths fit a parameter record of their name. sketches: (start, end, [(name, text), ...]).
pub(super) fn shown_unit(b: &[u8], sketches: &[(usize, usize, &[(String, String)])], units: &[f64]) -> Option<f64> {
    let mut fit = vec![0; units.len()];
    for &(s, e, shown) in sketches.iter().filter(|x| !x.2.is_empty()) {
        let mut values: HashMap<String, Vec<f64>> = HashMap::new();
        for (j, nm) in parameter_records(b, s, e.min(b.len())) {
            if let Some(v) = param_value(b, j.saturating_sub(2)).filter(|v| v.is_finite()) {
                values.entry(nm).or_default().push(v);
            }
        }
        for (nm, text) in shown.iter().filter(|x| !x.1.contains('°')) {
            for (n, unit) in units.iter().enumerate() {
                fit[n] += values.get(nm).is_some_and(|vs| vs.iter().any(|v| shown_as(text, *v, *unit))) as usize;
            }
        }
    }
    let best = *fit.iter().max()?;
    let mut first = (0..units.len()).filter(|n| fit[*n] == best);
    let n = first.next()?;
    (best > 0 && first.next().is_none()).then(|| units[n])
}

/// A sketch keeps a dimension's earlier states and those of others that had its name. The one in
/// force has the value SolidWorks shows for it, and is an angle where that has a degree sign. So a
/// dimension read otherwise, or not at all, is taken from the last record that fits.
fn shown_dimensions(b: &[u8], tags: &Tags, sk: &mut Sketch, s: usize, e: usize) {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    let round = R.get_or_init(|| regex::Regex::new(r"(?i)^\s*(?:R|Ø|DIA|<MOD-DIAM>)").unwrap());
    let Some(unit) = sk.shown_unit else { return };
    let e = e.min(b.len());
    let parameters = parameter_records(b, s, e);
    let known: HashMap<String, usize> = sk.dims.iter().enumerate().map(|(n, d)| (d.name.clone(), n)).collect();
    for (nm, text) in &sk.shown.clone() {
        if sk.counts.contains_key(nm) { continue; }
        let angle = text.contains('°');
        let now = known.get(nm).map(|n| &sk.dims[*n]).filter(|d| shown_as(text, d.value, unit));
        let (v, mut handles) = if let Some(now) = now {
            if (now.cls == "sgAnglDim") == angle { continue; }
            (now.value, now.handles.clone())
        } else {
            let fits = parameters.iter().filter(|p| p.1 == *nm)
                .filter_map(|p| param_value(b, p.0.saturating_sub(2)).filter(|v| v.is_finite() && shown_as(text, *v, unit)).map(|v| (p.0, v))).last();
            let Some((j, v)) = fits else { continue };
            (v, dimension_handles(b, tags, j, e.min(j + 400), &parameters, sk.short_handles))
        };
        let round_one = handles.len() == 1 && round.is_match(text);
        for h in &mut handles {
            if !matches!(h.cls.as_str(), "sgPointHandle" | "sgLineHandle" | "sgArcHandle") {
                h.cls = if round_one { "sgArcHandle" } else { "sgPointHandle" }.into();
            }
        }
        let lines = handles.iter().filter(|h| h.cls == "sgLineHandle").count();
        let mut exact = false;
        let cls = if angle {
            if handles.len() != 2 || lines != 2 { continue; }
            exact = measured_as(sk, &handles, v) == Some("sgAnglDim");
            "sgAnglDim"
        } else if round_one {
            if handles[0].cls != "sgArcHandle" { continue; }
            "sgCircleDim"
        } else if handles.len() == 2 {
            handles.sort_by_key(|h| h.cls == "sgLineHandle");
            let apart = circles_apart(sk, &handles, v);
            let cls = apart.as_ref().and_then(|on| if on[0].cls == "sgArcHandle" { Some("sgPntPntDist") } else { measured_as(sk, on, v) });
            match (cls.filter(|c| *c != "sgAnglDim"), apart) {
                (Some(cls), Some(on)) => { handles = on; exact = true; cls }
                _ => ["sgPntPntDist", "sgPntLineDist", "sgLLDist"][lines],
            }
        } else {
            continue;
        };
        let dim = Dim { name: nm.clone(), cls: cls.into(), value: v, handles };
        sk.measured.retain(|m| m.name != *nm);
        if exact { sk.measured.push(dim.clone()); }
        match known.get(nm) {
            Some(n) => sk.dims[*n] = dim,
            None => sk.dims.push(dim),
        }
    }
}

/// A distance along an axis between two points as far apart both ways fits either axis. Its
/// record's class tells which: the class name where it is declared, else the class number, which
/// is the same all through the file, where the other distances with it all run along one axis.
pub(super) fn settle_axes(b: &[u8], mut sketches: Vec<&mut Sketch>) {
    const AXES: [&str; 2] = ["sgPntPntHorDist", "sgPntPntVertDist"];
    let mut told: IndexMap<[u8; 2], HashSet<&str>> = IndexMap::new();
    let mut open = Vec::new();
    for (k, sk) in sketches.iter().enumerate() {
        let last: HashMap<String, usize> = parameter_records(b, sk.offset, sk.end.min(b.len())).into_iter().map(|(j, nm)| (nm, j)).collect();
        for (n, m) in sk.measured.iter().enumerate() {
            let Some(cls) = AXES.into_iter().find(|c| *c == m.cls) else { continue };
            let Some(&j) = last.get(&m.name).filter(|j| **j >= 24) else { continue };
            let at = |h: &Handle| sk.raw_point_ids.get(h.id as usize).copied().flatten().and_then(|p| sk.points.get(&p)).copied();
            let [Some(p), Some(q)] = [at(&m.handles[0]), at(&m.handles[1])] else { continue };
            let named = AXES.into_iter().find(|c| b[..j - 8].ends_with(c.as_bytes()));
            let number = [b[j - 10], b[j - 9]];
            if ((p.0 - q.0).abs() - (p.1 - q.1).abs()).abs() < 1e-9 {
                open.push((k, n, named, number));
            } else if named.is_none() {
                told.entry(number).or_default().insert(cls);
            }
        }
    }
    for (k, n, named, number) in open {
        let one = told.get(&number).filter(|t| t.len() == 1).and_then(|t| t.iter().next().copied());
        let Some(cls) = named.or(one) else { continue };
        let sk = &mut *sketches[k];
        let was = std::mem::replace(&mut sk.measured[n].cls, cls.into());
        let name = &sk.measured[n].name;
        for d in sk.dims.iter_mut().filter(|d| d.name == *name && d.cls == was) { d.cls = cls.into(); }
    }
}

/// The entries of a sketch's loop offsets (`sgPGMLoopOffsetEdgeData_c`): the signed distance, 8
/// zero bytes, the source curves (count and numbers), the entry's number, 0, the distance again and
/// two 3D points in the sketch's plane that far apart. Told by all of that agreeing.
fn offset_entries(b: &[u8], s: usize, e: usize) -> Vec<(u32, f64, [(f64, f64); 2])> {
    let e = e.min(b.len());
    if find_in(b, b"sgPGMLoopOffset", s, e).is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let points = |at: usize, v: f64| -> Option<[(f64, f64); 2]> {
        if at + 48 > e {
            return None;
        }
        let x: Vec<f64> = (0..6).map(|i| f64_at(b, at + 8 * i)).collect();
        (x[2] == 0.0 && x[5] == 0.0 && ((x[3] - x[0]).hypot(x[4] - x[1]) - v.abs()).abs() <= 1e-9)
            .then(|| [(x[0], x[1]), (x[3], x[4])])
    };
    let sized = |v: f64| v.abs() > 1e-5 && v.abs() < 10.0;
    for p in s..e.saturating_sub(72) {
        // the first entry's curves are listed apart: its number, 0, the distance and the points
        if u32_at(b, p) == 1 && u32_at(b, p + 4) == 0 && sized(f64_at(b, p + 8)) {
            let v = f64_at(b, p + 8);
            if let Some(x) = points(p + 16, v) {
                out.push((1, v, x));
            }
        }
        // an offset of edges from outside the sketch: the distance, 1, 0, 1, their count, 1, 0
        // and the points
        if sized(f64_at(b, p)) && p + 32 <= e && [1, 0, 1].iter().enumerate().all(|(i, x)| u32_at(b, p + 8 + 4 * i) == *x)
            && u32_at(b, p + 24) == 1 && u32_at(b, p + 28) == 0
        {
            let v = f64_at(b, p);
            if let Some(x) = points(p + 32, v) {
                out.push((0, v, x));
            }
        }
        if p + 84 > e {
            continue;
        }
        let v = f64_at(b, p);
        if !(v.abs() > 1e-5 && v.abs() < 10.0) || b[p + 8..p + 16] != [0; 8] {
            continue;
        }
        let n = u32_at(b, p + 16) as usize;
        let q = p + 20 + 4 * n.min(8);
        if !(1..=8).contains(&n) || q + 64 > e || u32_at(b, q + 4) != 0 || (f64_at(b, q + 8).abs() - v.abs()).abs() > 1e-12 {
            continue;
        }
        if let Some(x) = points(q + 16, v) {
            if u32_at(b, q) > 1 {
                out.push((u32_at(b, q), v, x));
            }
        }
    }
    out.sort_by_key(|x| x.0);
    out
}

/// Read each dimension class's current parameter and only the handles before the next parameter.
fn read_dimensions(b: &[u8], raw_tags: &Tags, declared: &Tags, sk: &mut Sketch, s: usize, e: usize) {
    let e = e.min(b.len());
    let mut estimated = raw_tags.clone();
    if let Some(point_tag) = declared.iter().find(|(_, cls)| *cls == "sgPointHandle").map(|(tag, _)| *tag) {
        for curve_cls in ["sgLineHandle", "sgArcHandle"] {
            let Some(curve_tag) = declared.iter().find(|(_, cls)| *cls == curve_cls).map(|(tag, _)| *tag) else { continue };
            let Some(observed) = raw_tags.iter().filter(|(_, cls)| *cls == curve_cls).map(|(tag, _)| *tag).min() else { continue };
            let want = observed as i64 - (curve_tag as i64 - point_tag as i64);
            let mut unknown = HashSet::new();
            for rel in rel_head().captures_iter(&b[s..e]) {
                let start = s + rel.get(0).unwrap().end();
                let end = e.min(start + 200);
                for h in handle_re(sk.short_handles).captures_iter(&b[start..end]) {
                    let tag = u16_at(b, start + h.get(1).unwrap().start()) as u32;
                    if !matches!(raw_tags.get(&tag).map(String::as_str), Some("sgPointHandle" | "sgLineHandle" | "sgArcHandle")) {
                        unknown.insert(tag);
                    }
                }
            }
            if let Some(tag) = unknown.into_iter().filter(|tag| (*tag as i64 - want).abs() <= 6).min_by_key(|tag| (*tag as i64 - want).abs()) {
                estimated.insert(tag, "sgPointHandle".into());
            }
            break;
        }
    }
    let tags = &estimated;
    let mut starts: Vec<(usize, String, usize)> = Vec::new();
    let mut boundaries: Vec<(usize, Option<String>)> = Vec::new();
    let mut from = s;
    while let Some(i) = find_in(b, &[0xff, 0xff, 0x01, 0x00], from, e) {
        from = i + 1;
        if b.get(i + 5) != Some(&0) || i + 6 > e {
            continue;
        }
        let n = b[i + 4] as usize;
        let name: String = b[(i + 6).min(b.len())..(i + 6 + n).min(b.len())].iter().map(|&c| c as char).collect();
        if name.as_bytes().first().is_some_and(|c| c.is_ascii_alphabetic()) && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            boundaries.push((i, DIM_CLASSES.contains(&name.as_str()).then(|| name.clone())));
        }
        if DIM_CLASSES.contains(&name.as_str()) {
            starts.push((i, name, i + 6 + n));
        }
    }
    let tag_of: HashMap<&str, u32> = tags.iter().map(|(k, v)| (v.as_str(), *k)).collect();
    for cls in DIM_CLASSES {
        let Some(&t) = tag_of.get(cls) else { continue };
        if t > 0xFFFF {
            continue;
        }
        let mut needle = (t as u16).to_le_bytes().to_vec();
        needle.extend_from_slice(&[0, 0, 0, 0]);
        let mut from = s;
        while let Some(i) = find_in(b, &needle, from, e) {
            from = i + needle.len();
            starts.push((i, cls.to_string(), i + 2));
            boundaries.push((i, Some(cls.to_string())));
        }
    }
    boundaries.sort();
    let parameters = parameter_records(b, s, e);
    for &(j, _) in &parameters {
        if j < s + 10 || b[j - 8..j - 4] != [0; 4] || u16_at(b, j - 10) & 0x8000 == 0 {
            continue;
        }
        // a later use of the offset class, where its tag isn't known: a zero offset naming nothing,
        // in a file that declares the class
        let zero = b[j - 12..j - 10] == [1, 0] && param_value(b, j - 2) == Some(0.0)
            && [&b"\x0b\x00sgOffsetDim"[..], b"\x0d\x00sgSkOffsetDim"].iter().any(|name| find_in(b, name, 0, s).is_some());
        let known = boundaries.iter().any(|(at, cls)| *at == j - 10 && cls.is_some());
        if zero && !known && dimension_handles(b, tags, j, e, &parameters, sk.short_handles).is_empty() {
            starts.push((j - 10, "sgSkOffsetDim".into(), j - 2));
            continue;
        }
        if let Some(Some(cls)) = boundaries.iter().filter(|(at, _)| *at <= j - 10).map(|(_, cls)| cls).last() {
            let handles = dimension_handles(b, tags, j, e, &parameters, sk.short_handles);
            let count = |kind: &str| handles.iter().filter(|h| h.cls == kind).count();
            let compatible = match cls.as_str() {
                "sgPntPntDist" | "sgPntPntHorDist" | "sgPntPntVertDist" => count("sgPointHandle") >= 2,
                "sgLLDist" | "sgAnglDim" => count("sgLineHandle") >= 2,
                "sgCircleDim" => count("sgArcHandle") >= 1,
                "sgPntLineDist" => count("sgPointHandle") >= 1 && count("sgLineHandle") >= 1,
                // (a further offset of the class names nothing: its value alone is current)
                "sgSkOffsetDim" | "sgOffsetDim" => handles.is_empty() && b[j - 12..j - 10] == [1, 0],
                _ => false,
            };
            if compatible {
                starts.push((j - 10, cls.clone(), j - 2));
            }
        }
    }
    starts.sort();
    let mut found: IndexMap<String, (String, f64, Vec<Handle>)> = IndexMap::new();
    for n in 0..starts.len() {
        let (i, ref cls, data) = starts[n];
        let end = if n + 1 < starts.len() { starts[n + 1].0 } else { e.min(i + 600) };
        let Some(first) = find_in(b, &[0xff, 0xfe, 0xff], data, data + 40) else { continue };
        let ln = *b.get(first + 3).unwrap_or(&0) as usize;
        let nm = utf16(&b[(first + 4).min(b.len())..(first + 4 + 2 * ln).min(b.len())]);
        let Some(j) = parameters.iter().filter(|(at, name)| *at >= data && *at < end && name == &nm).map(|(at, _)| *at).last() else { continue };
        let Some(v) = param_value(b, j.saturating_sub(2)) else { continue };
        if nm.is_empty() {
            continue;
        }
        let handles = dimension_handles(b, tags, j, end, &parameters, sk.short_handles);
        let cls = if cls == "sgOffsetDim" { "sgSkOffsetDim" } else { cls.as_str() };
        // offsets are kept in the order of their current records, the order they were made in
        if cls == "sgSkOffsetDim" {
            found.shift_remove(&nm);
        }
        found.insert(nm, (cls.to_string(), v, handles));
    }
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    let mut raw_points: Vec<(u32, f64, f64, bool)> = entities(b, s, e).iter().filter_map(|x| {
        if let Ent::P(pid, x, y, located) = x { Some((*pid, *x, *y, *located)) } else { None }
    }).collect();
    let has_raw_points = !raw_points.is_empty();
    if raw_points.is_empty() {
        raw_points.extend(order.iter().map(|pid| (*pid, sk.points[pid].0, sk.points[pid].1, true)));
    }
    for &(j, ref nm) in &parameters {
        if found.contains_key(nm) {
            continue;
        }
        let handles = dimension_handles(b, tags, j, e, &parameters, sk.short_handles);
        let kinds: Vec<&str> = handles.iter().map(|h| h.cls.as_str()).collect();
        let Some(v) = param_value(b, j.saturating_sub(2)) else { continue };
        if kinds == ["sgPointHandle", "sgPointHandle"] {
            // the handles' numbering differs by file: the record position (with the record's own
            // coordinates checked against the point), the point id directly, or the position one
            // back. Each reading is taken only when its measure equals the saved value exactly;
            // the first reading that fits is used (the same discipline as the writer's modes).
            let mut readings: Vec<([(f64, f64); 2], Vec<Handle>)> = Vec::new();
            let positions: Vec<Vec<usize>> = handles.iter().map(|h| {
                let mut candidates = Vec::new();
                if let Some(&(pid, x, y, true)) = raw_points.get(h.id as usize) {
                    if pid != 0xFFFF_FFFF {
                        candidates.extend(order.iter().enumerate().filter(|(_, q)| {
                            sk.points.get(*q).is_some_and(|p| **q == pid && (p.0 - x).hypot(p.1 - y) < 1e-12)
                        }).map(|(i, _)| i));
                    }
                }
                candidates
            }).collect();
            if positions.iter().all(|candidates| candidates.len() == 1) {
                let pts = [raw_points[handles[0].id as usize], raw_points[handles[1].id as usize]];
                readings.push(([(pts[0].1, pts[0].2), (pts[1].1, pts[1].2)],
                               positions.into_iter().map(|candidates| Handle { cls: "sgPointHandle".into(), id: candidates[0] as u32 }).collect()));
            }
            if handles.iter().all(|h| sk.points.contains_key(&h.id)) {
                readings.push(([sk.points[&handles[0].id], sk.points[&handles[1].id]],
                               handles.iter().map(|h| Handle { cls: "sgPointHandle".into(), id: h.id }).collect()));
            }
            // handle 0 can name the origin (the writer reads it so): (0, 0) with the measure checked
            if handles.iter().any(|h| h.id == 0) && handles.iter().all(|h| h.id == 0 || sk.points.contains_key(&h.id)) {
                let pt = |h: &Handle| if h.id == 0 { (0.0, 0.0) } else { sk.points[&h.id] };
                readings.push(([pt(&handles[0]), pt(&handles[1])],
                               handles.iter().map(|h| Handle { cls: "sgPointHandle".into(), id: h.id }).collect()));
            }
            if handles.iter().all(|h| h.id > 0 && (h.id as usize) <= order.len() && sk.points.contains_key(&order[h.id as usize - 1])) {
                readings.push(([sk.points[&order[handles[0].id as usize - 1]], sk.points[&order[handles[1].id as usize - 1]]],
                               handles.iter().map(|h| Handle { cls: "sgPointHandle".into(), id: order[h.id as usize - 1] }).collect()));
            }
            for (pts, normalized) in readings {
                let (dx, dy) = (pts[1].0 - pts[0].0, pts[1].1 - pts[0].1);
                let measures = [("sgPntPntDist", dx.hypot(dy)), ("sgPntPntHorDist", dx.abs()), ("sgPntPntVertDist", dy.abs())];
                if let Some((cls, _)) = measures.into_iter().find(|(_, measure)| (measure - v).abs() < 1e-9) {
                    found.insert(nm.clone(), (cls.into(), v, normalized));
                    break;
                }
            }
        } else if kinds == ["sgLineHandle", "sgLineHandle"] {
            let keys = handles.iter().map(|h| ("line".to_string(), h.id as u16)).collect::<Vec<_>>();
            if keys.iter().all(|key| sk.curve_of.contains_key(key)) {
                let cids = keys.iter().map(|key| sk.curve_of[key].clone()).collect::<Vec<_>>();
                if cids[0] != cids[1] && cids.iter().all(|cid| cid.starts_with('l')) {
                    let lines = cids.into_iter().map(|cid| cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1)).copied())).collect::<Vec<_>>();
                    if let [Some((a, b)), Some((c, d))] = lines.as_slice() {
                        let (pa, pb, pc, pd) = (sk.points[a], sk.points[b], sk.points[c], sk.points[d]);
                        let (u, w) = ((pb.0 - pa.0, pb.1 - pa.1), (pd.0 - pc.0, pd.1 - pc.1));
                        let (lu, lw) = (u.0.hypot(u.1), w.0.hypot(w.1));
                        if lu > 0.0 && lw > 0.0 && (u.0 * w.1 - u.1 * w.0).abs() < 1e-9 * lu * lw {
                            let distance = ((pc.0 - pa.0) * w.1 - (pc.1 - pa.1) * w.0).abs() / lw;
                            if (distance - v.abs()).abs() < 1e-9 {
                                found.insert(nm.clone(), ("sgLLDist".into(), v, handles));
                            }
                        }
                    }
                }
            }
        } else if kinds == ["sgPointHandle", "sgLineHandle"] {
            let h = handles[0].id as usize;
            let mut candidates = Vec::new();
            if let Some(&(pid, x, y, true)) = raw_points.get(h) {
                if pid != 0xFFFF_FFFF {
                    candidates.extend(order.iter().enumerate().filter(|(_, q)| {
                        sk.points.get(*q).is_some_and(|p| **q == pid && (p.0 - x).hypot(p.1 - y) < 1e-12)
                    }).map(|(i, _)| i));
                }
            }
            let key = ("line".to_string(), handles[1].id as u16);
            let cid = sk.curve_of.get(&key).cloned();
            if candidates.len() == 1 {
                if let Some(cid) = cid.filter(|cid| cid.starts_with('l')) {
                    if let Some(&(a, b)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) {
                        let (p, pa, pb) = (raw_points[h], sk.points[&a], sk.points[&b]);
                        let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
                        let length = dx.hypot(dy);
                        let distance = if length > 0.0 { ((p.1 - pa.0) * dy - (p.2 - pa.1) * dx).abs() / length } else { -1.0 };
                        if (distance - v).abs() < 1e-9 {
                            let normalized = vec![Handle { cls: "sgPointHandle".into(), id: candidates[0] as u32 }, handles[1].clone()];
                            found.insert(nm.clone(), ("sgPntLineDist".into(), v, normalized));
                        }
                    }
                }
            }
            if !found.contains_key(nm) && sk.curve_of.get(&key).is_none() {
                // the line can be projected model geometry: SolidWorks stores the dimension's
                // attachment — the projected edge's endpoints and the measured value — in the
                // sketch's records (F-038, see the Python). Unique (line, anchor) only.
                let mut anchors: Vec<u32> = Vec::new();
                if let Some(&(pid, x, y, true)) = raw_points.get(h) {
                    if pid != 0xFFFF_FFFF {
                        let cands: Vec<u32> = order.iter().filter(|q| sk.points.get(*q).is_some_and(|p| **q == pid && (p.0 - x).hypot(p.1 - y) < 1e-12)).copied().collect();
                        if cands.len() == 1 {
                            anchors.push(cands[0]);
                        }
                    }
                }
                if sk.points.contains_key(&(h as u32)) {
                    anchors.push(h as u32);
                }
                if h > 0 && h <= order.len() && sk.points.contains_key(&order[h - 1]) {
                    anchors.push(order[h - 1]);
                }
                if h == 0 {
                    anchors.push(0);
                }
                let mut ptab = sk.points.clone();
                ptab.entry(0).or_insert((0.0, 0.0));
                anchors.sort_unstable();
                anchors.dedup();
                let mut combos: Vec<((f64, f64), (f64, f64), u32)> = Vec::new();
                for line in attachment_lines(b, s, e, v) {
                    let ((x1, y1), (x2, y2)) = line;
                    let (dx, dy) = (x2 - x1, y2 - y1);
                    let length = dx.hypot(dy);
                    for &pid in &anchors {
                        let pa = ptab[&pid];
                        let distance = if length > 0.0 { ((pa.0 - x1) * dy - (pa.1 - y1) * dx).abs() / length } else { -1.0 };
                        if (distance - v).abs() < 1e-9 && !combos.contains(&(line.0, line.1, pid)) {
                            combos.push((line.0, line.1, pid));
                        }
                    }
                }
                if combos.len() == 1 {
                    let ((x1, y1), (x2, y2), pid) = combos[0];
                    let mut new_ids = Vec::new();
                    for xy in [(x1, y1), (x2, y2)] {
                        let existing = sk.points.iter().find(|(_, p2)| (p2.0 - xy.0).hypot(p2.1 - xy.1) < 1e-12).map(|(q, _)| *q);
                        match existing {
                            Some(q) => new_ids.push(q),
                            None => {
                                let nid = sk.points.keys().max().copied().unwrap_or(0) + 1;
                                sk.points.insert(nid, xy);
                                new_ids.push(nid);
                            }
                        }
                    }
                    sk.lines.push((new_ids[0], new_ids[1]));
                    let n = sk.lines.len() - 1;
                    sk.construction.insert(n);
                    sk.curve_of.insert(key.clone(), format!("l{}", n + 1));
                    let normalized = vec![Handle { cls: "sgPointHandle".into(), id: pid }, handles[1].clone()];
                    found.insert(nm.clone(), ("sgPntLineDist".into(), v, normalized));
                }
            }
        } else if kinds == ["sgArcHandle"] {
            let key = ("arc".to_string(), handles[0].id as u16);
            let cid = sk.curve_of.get(&key).cloned();
            let mut r = None;
            if let Some(cid) = cid {
                if cid.starts_with('c') {
                    r = cid[1..].parse::<usize>().ok().and_then(|n| sk.circles.get(n.saturating_sub(1))).map(|c| c.1);
                } else if cid.starts_with('a') {
                    r = cid[1..].parse::<usize>().ok().and_then(|n| sk.arcs.get(n.saturating_sub(1))).map(|&(a, _b, ctr)| {
                        let (pa, pc) = (sk.points[&a], sk.points[&ctr]);
                        (pa.0 - pc.0).hypot(pa.1 - pc.1)
                    });
                }
            }
            if r.is_some_and(|r| (r - v).abs() < 1e-9 || (2.0 * r - v).abs() < 1e-9) {
                found.insert(nm.clone(), ("sgCircleDim".into(), v, handles));
            }
        }
    }
    for (_nm, (cls, v, handles)) in found.iter_mut() {
        if !matches!(cls.as_str(), "sgPntPntDist" | "sgPntPntHorDist" | "sgPntPntVertDist") || handles.is_empty() || handles.iter().any(|h| h.cls != "sgSketch") {
            continue;
        }
        let positions: Vec<Vec<usize>> = handles.iter().map(|h| {
            let mut candidates = Vec::new();
            if let Some(&(pid, x, y, true)) = raw_points.get(h.id as usize) {
                if pid != 0xFFFF_FFFF {
                    candidates.extend(order.iter().enumerate().filter(|(_, q)| {
                        sk.points.get(*q).is_some_and(|p| **q == pid && (p.0 - x).hypot(p.1 - y) < 1e-12)
                    }).map(|(i, _)| i));
                }
            }
            candidates
        }).collect();
        if positions.len() != 2 || positions.iter().any(|candidates| candidates.len() != 1) {
            continue;
        }
        let (pa, pb) = (raw_points[handles[0].id as usize], raw_points[handles[1].id as usize]);
        let (dx, dy) = (pb.1 - pa.1, pb.2 - pa.2);
        let measure = match cls.as_str() {
            "sgPntPntDist" => dx.hypot(dy),
            "sgPntPntHorDist" => dx.abs(),
            _ => dy.abs(),
        };
        if (measure - *v).abs() < 1e-9 {
            *handles = positions.into_iter().map(|candidates| Handle { cls: "sgPointHandle".into(), id: candidates[0] as u32 }).collect();
        }
    }
    if has_raw_points {
        for (n, (j, nm)) in parameters.iter().enumerate() {
            let Some((cls, value, handles)) = found.get_mut(nm) else { continue };
            if !handles.is_empty() || !matches!(cls.as_str(), "sgPntPntDist" | "sgPntPntHorDist" | "sgPntPntVertDist" | "sgLLDist" | "sgPntLineDist") { continue; }
            if !param_value(b, j.saturating_sub(2)).is_some_and(|v| (v - *value).abs() <= 1e-12) { continue; }
            let end = parameters.get(n + 1).map_or(e, |(at, _)| *at);
            let h = if matches!(cls.as_str(), "sgLLDist" | "sgPntLineDist") {
                legacy_dimension_lines(b, tags, *j, end, &raw_points, &order, sk, cls, *value)
            } else {
                legacy_dimension_points(b, tags, *j, end, &raw_points, &order, &sk.points, cls, *value)
            };
            if !h.is_empty() { *handles = h; }
        }
    }
    sk.dims = found.into_iter().map(|(nm, (cls, v, h))| Dim { name: nm, cls, value: v, handles: h }).collect();
}

/// The sketch's relations: u32 type, u32 2, 4 zero bytes, `FE FF 00 00`, then handles to the
/// entities related, in groups that end with an `FFFF FFFF` pair. Stored raw: (type, groups of
/// (kind, id)) with kind point / line / arc.
fn read_relations(b: &[u8], tags: &Tags, sk: &mut Sketch, s: usize, e: usize) {
    let e = e.min(b.len());
    if s >= e {
        return;
    }
    let heads: Vec<(usize, usize, u8)> = rel_head()
        .captures_iter(&b[s..e])
        .map(|c| {
            let m = c.get(0).unwrap();
            (s + m.start(), s + m.end(), c.get(1).unwrap().as_bytes()[0])
        })
        .collect();
    let first = sk.relations.len();
    for (n, &(st, mend, kind)) in heads.iter().enumerate() {
        if b[st + 6] != 0 && b[st + 4] == 2 {
            continue; // no longer in force: it only ends the one before it
        }
        let end = if n + 1 < heads.len() { heads[n + 1].0 } else { e.min(mend + 200) };
        let (mut groups, mut cur): (Vec<Vec<Handle>>, Vec<Handle>) = (vec![], vec![]);
        let hi = end.min(mend + 200);
        for at in finditer(handle_re(sk.short_handles), b, mend, hi) {
            let tag = u16_at(b, at) as u32;
            let hid = u16_at(b, at + 2) as u32;
            if tag == 0xFFFF {
                if !cur.is_empty() {
                    groups.push(std::mem::take(&mut cur));
                }
                continue;
            }
            let cls = tags.get(&tag).cloned().unwrap_or_default();
            let kind = match cls.as_str() {
                "sgPointHandle" => "point".to_string(),
                "sgLineHandle" => "line".to_string(),
                "sgArcHandle" => "arc".to_string(),
                "" => "?".to_string(),
                c => c.to_string(),
            };
            cur.push(Handle { cls: kind, id: hid });
        }
        if !cur.is_empty() {
            groups.push(cur);
        }
        sk.relations.push(Relation { kind: kind as u32, groups });
    }
    name_point_handles(&mut sk.relations[first..]);
}

/// As `_name_point_handles`: a point handle tag the class numbering gives no handle class, settled
/// by a relation that needs a point there, with no relation using it as a curve.
fn name_point_handles(relations: &mut [Relation]) {
    let known = |k: &str| matches!(k, "point" | "line" | "arc");
    let (mut as_point, mut as_curve) = (HashSet::new(), HashSet::new());
    for r in relations.iter() {
        for g in &r.groups {
            let other: Vec<&String> = g.iter().map(|h| &h.cls).filter(|k| !known(k)).collect();
            if other.is_empty() {
                continue;
            }
            let rest: Vec<&str> = g.iter().map(|h| h.cls.as_str()).filter(|k| known(k)).collect();
            if (matches!(r.kind, 25 | 26) && g.len() == 2 && other.len() == 2)
                || (r.kind == 12 && g.len() == 2 && matches!(rest[..], ["line"] | ["arc"]))
                || (r.kind == 11 && g.len() == 3 && other.len() == 2 && matches!(rest[..], ["line"]))
                // (a point at the intersection of two lines or arcs: a virtual sharp)
                || (r.kind == 13 && g.len() == 3 && other.len() == 1 && rest.len() == 2)
            {
                as_point.extend(other.into_iter().cloned());
            } else if matches!(r.kind, 4 | 5 | 7 | 8 | 27) || (r.kind == 6 && g.len() == 2 && other.len() == 2) {
                as_curve.extend(other.into_iter().cloned());
            }
        }
    }
    for h in relations.iter_mut().flat_map(|r| r.groups.iter_mut()).flatten() {
        if as_point.contains(&h.cls) && !as_curve.contains(&h.cls) {
            h.cls = "point".into();
        }
    }
}

/// Whether the `1E 00` at `k` is a curve record's first end, the 31st point of the sketch's list,
/// and not the mark a point's coordinates follow. A curve record goes on with its last end (u16),
/// its flag (u16, 0 construction or 1), two zero bytes and its direction as a double, 1 or -1. In
/// a point record those bytes are the end of x and the start of y.
fn curve_starts_at_30(b: &[u8], k: usize) -> bool {
    k + 16 <= b.len() && matches!(b[k + 4..k + 8], [0 | 1, 0, 0, 0]) && f64_at(b, k + 8).abs() == 1.0
}

/// Whether a point's x and y follow the u16 at k. It is mostly `1E 00`; in others some of the three
/// bits above the lowest two are clear (`0E`, `12`, `1A`, `16`). A curve record has its first
/// end there.
fn point_mark(b: &[u8], k: usize) -> bool {
    k + 18 <= b.len() && b[k] & 0xe3 == 2 && b[k + 1] == 0 && !curve_starts_at_30(b, k)
        && (b[k] == 0x1e || [f64_at(b, k + 2), f64_at(b, k + 10)].iter().all(|v| *v == 0.0 || (1e-30 < v.abs() && v.abs() < 1000.0)))
}

/// Curve-handle tags for a file whose numbering has drifted before its first sketch,
/// as `_handle_tags_file`: only where no handle tag in any point's list is one the numbering
/// gives a curve class, those tags take the curve classes in the order the stream brings them in.
pub fn handle_tags_file(b: &[u8], tags: &Tags, recs: &[crate::archive::Record]) -> Tags {
    let curve = |c: Option<&String>| matches!(c.map(|s| s.as_str()), Some("sgLineHandle") | Some("sgArcHandle"));
    let size = if short_handles(b, 0, b.len()) { 8 } else { 12 };
    let mut seen: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    let mut from = 0;
    while let Some(i) = find_in(b, &[0xff, 0xff, 0x1f, 0x00], from, b.len()) {
        from = i + 1;
        let Some(j) = find_in(b, &[0x1e, 0x00], i + 30, i + 80) else { continue };
        let ok = b.get(j.wrapping_sub(2)..j) == Some(&[0xf0, 0x3f][..])
            || (j >= 10 && b[j - 10..j - 8] == [0xf0, 0x3f] && b[j - 8..j] == [0u8; 8]);
        if j + 22 > b.len() || !ok {
            continue;
        }
        let mut k = j + 22;
        for _ in 0..16 {
            if k + size > b.len() {
                break;
            }
            let t = u16_at(b, k) as u32;
            if t & 0x8000 == 0 || t == 0xFFFF || b[k + 4..k + 8] != [0xff; 4] {
                break;
            }
            seen.insert(t);
            k += size;
        }
    }
    let mut out = Tags::new();
    if seen.is_empty() || seen.iter().any(|t| curve(tags.get(t))) {
        return out;
    }
    let mut order: Vec<String> = Vec::new();
    for r in recs {
        if r.new_class && curve(Some(&r.cls)) && !order.contains(&r.cls) {
            order.push(r.cls.clone());
        }
    }
    if order.len() == seen.len() {
        out.extend(seen.into_iter().zip(order));
    }
    out
}

/// A sketch record: a point (id, x, y, located) or a curve (id, first end, last end, flag, tail).
pub(super) enum Ent {
    P(u32, f64, f64, bool),
    S(u32, u16, u16, u16, [u16; 6]),
    /// A curve on a model edge (first end, last end, tail), only where asked for.
    E(u16, u16, [u16; 6]),
}

/// The pairs of points the curve records join with a drawn straight line and with no arc.
fn drawn_straight(b: &[u8], s: usize, e: usize) -> HashSet<(u32, u32)> {
    let mut seen = HashSet::new();
    let ids: Vec<Option<u32>> = entities(b, s, e).iter().filter_map(|x| match x {
        Ent::P(id, _, _, located) => Some((*located && *id != 0xFFFF_FFFF && seen.insert(*id)).then_some(*id)),
        _ => None,
    }).collect();
    let at = |k: u16| ids.get(k as usize).copied().flatten();
    let (mut lines, mut rounds) = (HashSet::new(), HashSet::new());
    for x in entities_on(b, s, e, true, None) {
        let (a, c, flag, round) = match x {
            Ent::S(_, a, c, flag, tail) => (a, c, flag, tail[1] == 0xFFFE),
            Ent::E(a, c, tail) => (a, c, 0, tail[1] == 0xFFFE),
            Ent::P(..) => continue,
        };
        let (Some(p), Some(q)) = (at(a), at(c)) else { continue };
        if round {
            rounds.insert((p.min(q), p.max(q)));
        } else if flag == 1 && p != q {
            lines.insert((p.min(q), p.max(q)));
        }
    }
    lines.retain(|x| !rounds.contains(x));
    lines
}

/// The line at each position of the sketch's list of curve records, by which newer files name
/// lines in dimensions: (first end, last end, whether it lies on a model edge, whether it is
/// construction), None for a curve that is no line read.
fn record_lines(ents: &[Ent], raw_ids: &[Option<u32>], points: &IndexMap<u32, (f64, f64)>) -> Vec<Option<(u32, u32, bool, bool)>> {
    ents.iter().filter_map(|x| match x {
        Ent::P(..) => None,
        Ent::S(_, a, c, flag, tail) => Some((*a, *c, tail, false, *flag == 0)),
        Ent::E(a, c, tail) => Some((*a, *c, tail, true, true)),
    }).map(|(a, c, tail, edge, axis)| {
        let at = |k: u16| raw_ids.get(k as usize).copied().flatten().filter(|p| points.contains_key(p));
        let (pa, pc) = (at(a)?, at(c)?);
        (tail[1] != 0xFFFE && pa != pc).then_some((pa, pc, edge, axis))
    }).collect()
}

/// The circles and arcs of the same list, which dimensions number by themselves: (centre, first
/// end, whether it lies on a model edge), None where one is not read or its ends are not as far
/// from its centre.
fn record_circles(ents: &[Ent], raw_ids: &[Option<u32>], points: &IndexMap<u32, (f64, f64)>) -> Vec<Option<(u32, u32, bool)>> {
    ents.iter().filter_map(|x| match x {
        Ent::S(_, a, c, _, tail) if tail[1] == 0xFFFE => Some((tail[0], *a, *c, false)),
        Ent::E(a, c, tail) if tail[1] == 0xFFFE => Some((tail[0], *a, *c, true)),
        _ => None,
    }).map(|(centre, a, c, edge)| {
        let at = |k: u16| raw_ids.get(k as usize).copied().flatten().and_then(|id| Some((id, *points.get(&id)?)));
        let ((pk, m), (pa, u), (_, v)) = (at(centre)?, at(a)?, at(c)?);
        let (r, r2) = ((u.0 - m.0).hypot(u.1 - m.1), (v.0 - m.0).hypot(v.1 - m.1));
        (r > 1e-9 && (r - r2).abs() < 1e-9).then_some((pk, pa, edge))
    }).collect()
}

/// Add the construction circles and arcs only a curve record holds: the points' own list of curves
/// leaves some out. They bound no profile, but dimensions and relations name them. Each gets the
/// number that list would give it, where the other curves' numbers say how it counts.
fn construction_rounds(sk: &mut Sketch, ents: &[Ent]) {
    let apart = |sk: &Sketch, p: u32, q: u32| (sk.points[&p].0 - sk.points[&q].0).hypot(sk.points[&p].1 - sk.points[&q].1);
    let drawn = |sk: &Sketch, (a, c): (u32, u32), pk: Option<u32>| -> Option<String> {
        let near = |p: u32, q: u32| apart(sk, p, q) < 1e-9;
        let Some(pk) = pk else { return sk.lines.iter().position(|l| *l == (a, c) || *l == (c, a)).map(|n| format!("l{}", n + 1)) };
        if a == c {
            let r = apart(sk, pk, a);
            return sk.circles.iter().position(|&(m, radius)| near(m, pk) && (radius - r).abs() < 1e-9).map(|n| format!("c{}", n + 1));
        }
        sk.arcs.iter().position(|&(x, y, m)| near(m, pk) && [x, y].iter().all(|p| near(*p, a) || near(*p, c))
            && [a, c].iter().all(|q| near(x, *q) || near(y, *q))).map(|n| format!("a{}", n + 1))
    };
    let mut number: HashMap<(String, String), i64> = HashMap::new();
    for ((kind, h), cid) in &sk.curve_of {
        number.entry((kind.clone(), cid.clone())).or_insert(*h as i64);
    }
    let (mut steps, mut new): (HashMap<i64, usize>, Vec<(u32, String)>) = Default::default();
    for x in ents {
        let Ent::S(rid, a, c, flag, tail) = x else { continue };
        let at = |k: u16| sk.raw_point_ids.get(k as usize).copied().flatten().filter(|p| sk.points.contains_key(p));
        let (Some(pa), Some(pc)) = (at(*a), at(*c)) else { continue };
        let rounded = tail[1] == 0xFFFE;
        let pk = if rounded { at(tail[0]) } else { None };
        if rounded && pk.is_none() || !rounded && pa == pc { continue; }
        let r = pk.map_or(0.0, |pk| apart(sk, pk, pa));
        if pk.is_some_and(|pk| r < TOL || (r - apart(sk, pk, pc)).abs() >= 1e-9) { continue; }
        if let Some(cid) = drawn(sk, (pa, pc), pk) {
            if let Some(h) = number.get(&(if rounded { "arc" } else { "line" }.to_string(), cid)) {
                *steps.entry(h - *rid as i64).or_default() += 1;
            }
        } else if let (Some(pk), 0) = (pk, *flag) {
            if pa == pc {
                sk.circles.push((pk, r));
                sk.construction_circles.insert(sk.circles.len() - 1);
                new.push((*rid, format!("c{}", sk.circles.len())));
            } else {
                sk.arcs.push((pa, pc, pk));
                sk.construction_arcs.insert(sk.arcs.len() - 1);
                new.push((*rid, format!("a{}", sk.arcs.len())));
            }
        }
    }
    let Some((step, _)) = steps.into_iter().max_by_key(|&(d, n)| (n, -d.abs(), d)) else { return };
    for (rid, cid) in new {
        if let Ok(h) = u16::try_from(rid as i64 + step) {
            sk.curve_of.entry(("arc".into(), h)).or_insert(cid);
        }
    }
}

/// A sketch's point and curve records in order (see the Python `_entities`).
/// Ported from cadkit-kernel crates/ck-sldprt/src/sketch.rs `entities`, MIT OR Apache-2.0.
pub(super) fn entities(b: &[u8], s: usize, e: usize) -> Vec<Ent> {
    entities_on(b, s, e, false, None)
}

/// `entities`, with each curve's segment number, the u32 before its id, which the region records
/// name it by, and whether an arc or circle runs anticlockwise (the i32 sense is 1, else -1). A
/// record drawn in a line style of its own (`FF*4 <u16> FF FF` for the FF*8) is then read too.
pub(super) fn entities_numbered(b: &[u8], s: usize, e: usize) -> (Vec<Ent>, Vec<(u32, bool)>) {
    let mut numbers = Vec::new();
    (entities_on(b, s, e, true, Some(&mut numbers)), numbers)
}

/// (segment number, whether it runs anticlockwise) of the curve record with its head at h.
fn segment(b: &[u8], h: usize, k: usize) -> (u32, bool) {
    (if h >= 8 { u32_at(b, h - 8) } else { 0 }, u32_at(b, k + 16) != u32::MAX)
}

/// Ids whose first record, one of those `entities` reads, refers to no other object: it has `00 00`
/// where the record of a model vertex or of the origin has the object's class.
fn unattached_points(b: &[u8], s: usize, e: usize) -> HashSet<u32> {
    static HEAD: OnceLock<regex::bytes::Regex> = OnceLock::new();
    let re = HEAD.get_or_init(|| regex::bytes::Regex::new(
        r"(?s-u)(.{4})\xff\xff[\x00-\x40]\x00[\x01-\x08]\xff{8}\x00\x00\x80\xbf.{16}\x80\xbf(..)").unwrap());
    let mut first: HashMap<u32, bool> = HashMap::new();
    for m in re.captures_iter(&b[s.saturating_sub(4)..e.min(b.len())]) {
        first.entry(u32_at(&m[1], 0)).or_insert(m[2] == [0, 0]);
    }
    first.into_iter().filter(|x| x.1).map(|x| x.0).collect()
}

/// A curve on a model edge refers to that edge as a point on something outside does, with its ends
/// further on: past an `F0 3F` (and 8 zero bytes in newer streams), a zero flag and a -1.0 eight
/// bytes on, as in a plain construction curve. It counts as a point not located, unless `edges` asks for it.
/// A record drawn in a line style of its own (a small number in the header's third FF pair) too.
fn entities_on(b: &[u8], s: usize, e: usize, edges: bool, mut numbers: Option<&mut Vec<(u32, bool)>>) -> Vec<Ent> {
    let e = e.min(b.len());
    let mut heads = Vec::new();
    let mut i = s.max(4);
    while let Some(j) = find_in(b, &[0xff, 0xff], i, e) {
        if j + 13 > e {
            break;
        }
        if b[j + 2] <= 0x40 && b[j + 3] == 0 && (1..=8).contains(&b[j + 4]) && b[j + 5..j + 9] == [0xff; 4] && b[j + 11..j + 13] == [0xff; 2]
            && (b[j + 9..j + 11] == [0xff; 2] || (edges || numbers.is_some()) && b[j + 10] == 0) {
            heads.push(j);
            i = j + 13;
        } else {
            i = j + 1;
        }
    }
    let (mut w, mut wo) = (0usize, 0usize);
    for &h in &heads {
        let Some(r) = find_in(b, &[0xf0, 0x3f], h + 13, (h + 4096).min(b.len())) else { continue };
        if b.get(r + 2..r + 4) == Some(&[0x1e, 0x00]) {
            wo += 1;
        } else if b.get(r + 2..r + 10) == Some(&[0; 8]) && b.get(r + 10..r + 12) == Some(&[0x1e, 0x00]) {
            w += 1;
        }
    }
    let zeros = if w + wo > 0 { w >= wo } else { true };
    let mut out = Vec::new();
    for (n, &h) in heads.iter().enumerate() {
        let end = heads.get(n + 1).copied().unwrap_or(b.len()).min(h + 4096);
        if b.get(h + 13..h + 17) != Some(&[0, 0, 0x80, 0xbf]) || b.get(h + 33..h + 35) != Some(&[0x80, 0xbf]) {
            continue;
        }
        let pid = u32_at(b, h - 4);
        if b.get(h + 35..h + 37) != Some(&[0, 0]) {
            let mut o = h + 35;
            let mut found = None;
            while found.is_none() {
                let Some(q) = find_in(b, &[0xf0, 0x3f], o, end) else { break };
                let k = q + 2 + if zeros { 8 } else { 0 };
                if (!zeros || b.get(q + 2..q + 10) == Some(&[0; 8])) && b.get(k..k + 2) == Some(&[0x1e, 0x00]) && k + 18 <= b.len() {
                    let (x, y) = (f64_at(b, k + 2), f64_at(b, k + 10));
                    if x.is_finite() && y.is_finite() {
                        found = Some((x, y));
                    }
                }
                o = q + 1;
            }
            if edges && found.is_none() {
                let mut o = h + 35;
                let mut edge = None;
                let mark: &[u8] = if zeros { &[0xf0, 0x3f, 0, 0, 0, 0, 0, 0, 0, 0] } else { &[0xf0, 0x3f] };
                while let Some(q) = find_in(b, mark, o, end) {
                    let k = q + mark.len();
                    if k + 32 <= b.len() && b[k + 4..k + 6] == [0; 2] && b[k + 8..k + 16] == (-1.0f64).to_le_bytes() {
                        if let Some(numbers) = numbers.as_deref_mut() {
                            numbers.push(segment(b, h, k));
                        }
                        edge = Some(Ent::E(u16_at(b, k), u16_at(b, k + 2), std::array::from_fn(|t| u16_at(b, k + 20 + 2 * t))));
                        break;
                    }
                    o = q + 2;
                }
                if let Some(edge) = edge {
                    out.push(edge);
                    continue;
                }
            }
            let (x, y) = found.unwrap_or((0.0, 0.0));
            out.push(Ent::P(pid, x, y, found.is_some()));
            continue;
        }
        let Some(r) = find_in(b, &[0xf0, 0x3f], h + 13, end) else { continue };
        let mut k = r + 2;
        if zeros {
            if b.get(k..k + 8) != Some(&[0; 8]) {
                continue;
            }
            k += 8;
        }
        if point_mark(b, k) {
            let (x, y) = (f64_at(b, k + 2), f64_at(b, k + 10));
            if x.is_finite() && y.is_finite() {
                out.push(Ent::P(pid, x, y, true));
            }
        } else if k + 32 <= b.len() {
            let tail: [u16; 6] = std::array::from_fn(|t| u16_at(b, k + 20 + 2 * t));
            out.push(Ent::S(pid, u16_at(b, k), u16_at(b, k + 2), u16_at(b, k + 4), tail));
            if let Some(numbers) = numbers.as_deref_mut() {
                numbers.push(segment(b, h, k));
            }
        }
    }
    out
}

fn joined(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

/// Whether curves from the records join every two points that a line or arc read from the points'
/// handles joins, and are at least one more for each line that has one end there. The kind may
/// differ (see the Python `_holds_the_reading`).
fn holds_the_reading(sk: &Sketch, lines: &[(u32, u32)], arcs: &[(u32, u32, u32)], circles: &[(u32, f64)], one_ended: usize) -> bool {
    let pairs: HashSet<(u32, u32)> = lines.iter().map(|l| joined(l.0, l.1)).chain(arcs.iter().map(|a| joined(a.0, a.1))).collect();
    sk.lines.iter().map(|l| joined(l.0, l.1)).chain(sk.arcs.iter().map(|a| joined(a.0, a.1))).all(|p| pairs.contains(&p))
        && arcs.len() + circles.len() >= sk.circles.len()
        && lines.len() + arcs.len() + circles.len() >= sk.lines.len() + sk.arcs.len() + sk.circles.len() + one_ended
}

/// Add the curves of the records that the points' handles did not give; what was read keeps its
/// numbers. False, with nothing added, where a curve is of another kind there (see the Python
/// `_add_missing`).
#[allow(clippy::too_many_arguments)]
fn add_missing(
    sk: &mut Sketch, points: &IndexMap<u32, (f64, f64)>, lines: &[(u32, u32)], arcs: &[(u32, u32, u32)], circles: &[(u32, f64)],
    cons: &std::collections::BTreeSet<usize>, partial: &IndexMap<u16, Vec<u32>>,
) -> bool {
    let of_lines = |v: &[(u32, u32)]| -> HashSet<(u32, u32)> { v.iter().map(|l| joined(l.0, l.1)).collect() };
    let of_arcs = |v: &[(u32, u32, u32)]| -> HashSet<(u32, u32)> { v.iter().map(|a| joined(a.0, a.1)).collect() };
    let near = |c: (u32, f64), d: (u32, f64)| {
        let (p, q) = (sk.points[&c.0], points[&d.0]);
        (p.0 - q.0).hypot(p.1 - q.1) < TOL && (c.1 - d.1).abs() < TOL
    };
    let other: Vec<usize> = (0..sk.circles.len()).filter(|&n| !circles.iter().any(|d| near(sk.circles[n], *d))).collect();
    let mut new: Vec<(u32, f64)> = circles.iter().filter(|d| !sk.circles.iter().any(|c| near(*c, **d))).copied().collect();
    let (mut have, had_arcs) = (of_lines(&sk.lines), of_arcs(&sk.arcs));
    if !have.is_subset(&of_lines(lines)) || !had_arcs.is_subset(&of_arcs(arcs)) {
        return false;
    }
    // one circle round another point: the record names its centre, the handle only a point on it
    if !other.is_empty() {
        if other.len() != 1 || new.len() != 1 || !of_arcs(arcs).is_subset(&had_arcs) {
            return false;
        }
        sk.circles[other[0]] = new.pop().unwrap();
    }
    let mut ends: Vec<(u16, u32)> =
        partial.iter().filter(|(cid, ps)| ps.len() == 1 && !sk.curve_of.contains_key(&("line".to_string(), **cid))).map(|(cid, ps)| (*cid, ps[0])).collect();
    for (n, l) in lines.iter().enumerate() {
        if !have.insert(joined(l.0, l.1)) {
            continue;
        }
        if cons.contains(&n) {
            sk.construction.insert(sk.lines.len());
        }
        sk.lines.push(*l);
        // (the line this end belongs to: its number stays the handle's)
        let own: Vec<usize> = (0..ends.len()).filter(|&k| ends[k].1 == l.0 || ends[k].1 == l.1).collect();
        if let [k] = own[..] {
            sk.curve_of.insert(("line".into(), ends.remove(k).0), format!("l{}", sk.lines.len()));
        }
    }
    sk.arcs.extend(arcs.iter().filter(|a| !had_arcs.contains(&joined(a.0, a.1))));
    sk.circles.extend(new);
    for (p, xy) in points {
        sk.points.entry(*p).or_insert(*xy);
    }
    true
}

/// Where the handle reading leaves curves unread, the sketch's curve records instead (see the
/// Python `_curves_from_records`). After cadkit-kernel crates/ck-sldprt/src/sketch.rs
/// `build_sketch`, MIT OR Apache-2.0.
fn curves_from_records(b: &[u8], sk: &mut Sketch, s: usize, e: usize, partial: &IndexMap<u16, Vec<u32>>) {
    static BAD: OnceLock<regex::Regex> = OnceLock::new();
    let re = BAD.get_or_init(|| regex::Regex::new(r"^(?:arc \d+: no centre found .*|(line|arc) \d+ has \d+ (end )?points)$").unwrap());
    let bad: Vec<String> = sk.problems.iter().filter(|p| re.is_match(p)).cloned().collect();
    // (where the only trouble is lines read with one end, the records also have to hold every curve
    // read, and one more for each such line; else `complete_one_ended` closes them. Nor beside an
    // ellipse, which the records don't hold as one)
    let read = !sk.lines.is_empty() || !sk.arcs.is_empty() || !sk.circles.is_empty();
    let settled = read && bad.iter().all(|p| is_one_end(p));
    if (settled && bad.is_empty()) || !sk.ellipses.is_empty() || !sk.conics.is_empty() {
        return;
    }
    let ents = entities(b, s, e);
    let pts: Vec<(u32, f64, f64, bool)> = ents.iter().filter_map(|x| if let Ent::P(a, b, c, d) = x { Some((*a, *b, *c, *d)) } else { None }).collect();
    let segs: Vec<(u32, u16, u16, u16, [u16; 6])> =
        ents.iter().filter_map(|x| if let Ent::S(a, b, c, d, t) = x { Some((*a, *b, *c, *d, *t)) } else { None }).filter(|x| x.0 != 0xFFFF_FFFF).collect();
    if segs.is_empty() {
        return;
    }
    let n = pts.len();
    let mut first: HashMap<u32, usize> = HashMap::new();
    for (k, x) in pts.iter().enumerate() {
        first.entry(x.0).or_insert(k);
    }
    let mut points = sk.points.clone();
    let (mut lines, mut arcs, mut circles) = (Vec::new(), Vec::new(), Vec::new());
    let mut cons = std::collections::BTreeSet::new();
    let mut curve_of: IndexMap<(String, u16), String> = IndexMap::new();
    let mut dropped = Vec::new();
    let pid = |k: usize, points: &mut IndexMap<u32, (f64, f64)>| -> Option<u32> {
        if k >= n || !pts[k].3 || pts[k].0 == 0xFFFF_FFFF || first[&pts[k].0] != k {
            return None;
        }
        points.insert(pts[k].0, (pts[k].1, pts[k].2));
        Some(pts[k].0)
    };
    let dist = |p: (f64, f64), q: (f64, f64)| (p.0 - q.0).hypot(p.1 - q.1);
    for &(cid, a, c, flag, tail) in &segs {
        let (a, c) = (a as usize, c as usize);
        if flag > 1 || a >= n || c >= n || cid > 0xFFFF {
            return;
        }
        let (Some(pa), Some(pc)) = (pid(a, &mut points), pid(c, &mut points)) else { return };
        if tail[1] == 0xFFFE {
            let Some(pk) = pid(tail[0] as usize, &mut points) else { return };
            if pk == pa || pk == pc {
                return;
            }
            let r = dist(points[&pk], points[&pa]);
            if r < TOL || (dist(points[&pk], points[&pc]) - r).abs() > 1e-6 * r.max(1e-3) {
                return;
            }
            if flag == 0 {
                dropped.push(format!("construction arc {cid}"));
                continue;
            }
            if pa == pc {
                circles.push((pk, r));
                curve_of.insert(("arc".into(), cid as u16), format!("c{}", circles.len()));
            } else {
                arcs.push((pa, pc, pk));
                curve_of.insert(("arc".into(), cid as u16), format!("a{}", arcs.len()));
            }
        } else if super::splines::is_record(&tail) {
            continue; // (a spline: read by itself, `splines::read`)
        } else if a == c {
            return;
        } else {
            if dist(points[&pa], points[&pc]) < TOL {
                return;
            }
            lines.push((pa, pc));
            if flag == 0 {
                cons.insert(lines.len() - 1);
            }
            curve_of.insert(("line".into(), cid as u16), format!("l{}", lines.len()));
        }
    }
    if lines.is_empty() && arcs.is_empty() && circles.is_empty() {
        return;
    }
    if settled {
        if !holds_the_reading(sk, &lines, &arcs, &circles, bad.len()) {
            return;
        }
        if add_missing(sk, &points, &lines, &arcs, &circles, &cons, partial) {
            sk.problems.retain(|p| !bad.contains(p));
            return;
        }
    }
    sk.points = points;
    sk.lines = lines;
    sk.arcs = arcs;
    sk.circles = circles;
    sk.construction = cons;
    sk.curve_of = curve_of;
    sk.problems.retain(|p| !bad.contains(p));
    sk.dropped.extend(dropped);
}

/// Recover a closed normal contour when point handles supplied only partial geometry.
///
/// Older streams can contain separate active and stale curve populations in one sketch. Only
/// located, non-construction records are considered here, and only if the entire set is valid
/// and closes. Curve-record ids remain in `srec_of`, separate from point-handle ids in
/// `curve_of`. Python counterpart: `_recover_closed_record_profile`.
fn recover_closed_record_profile(b: &[u8], sk: &mut Sketch, s: usize, e: usize) {
    // (not where a line read with one end is left for `complete_one_ended` to close from the
    // handles, nor beside an ellipse, which the records don't hold as one)
    if sk.problems.iter().any(|p| is_one_end(p)) || !sk.ellipses.is_empty() || !sk.conics.is_empty() {
        return;
    }
    let mut degree_now: HashMap<u32, usize> = HashMap::new();
    for (i, &(a, c)) in sk.lines.iter().enumerate() {
        if sk.construction.contains(&i) { continue; }
        *degree_now.entry(a).or_default() += 1;
        *degree_now.entry(c).or_default() += 1;
    }
    for (i, &(a, c, _)) in sk.arcs.iter().enumerate() {
        if sk.construction_arcs.contains(&i) { continue; }
        *degree_now.entry(a).or_default() += 1;
        *degree_now.entry(c).or_default() += 1;
    }
    let has_circle = (0..sk.circles.len()).any(|i| !sk.construction_circles.contains(&i));
    if (!degree_now.is_empty() && degree_now.values().all(|n| *n == 2)) || (degree_now.is_empty() && has_circle) {
        return;
    }

    let ents = entities(b, s, e);
    let pts: Vec<(u32, f64, f64, bool)> = ents.iter().filter_map(|x| {
        if let Ent::P(id, x, y, located) = x { Some((*id, *x, *y, *located)) } else { None }
    }).collect();
    let mut first = HashMap::new();
    for (i, p) in pts.iter().enumerate() { first.entry(p.0).or_insert(i); }
    let point = |pos: u16| -> Option<u32> {
        let i = pos as usize;
        if i >= pts.len() || !pts[i].3 || pts[i].0 == 0xFFFF_FFFF || first.get(&pts[i].0) != Some(&i) { None }
        else { Some(pts[i].0) }
    };
    let dist = |a: u32, c: u32| (sk.points[&a].0 - sk.points[&c].0).hypot(sk.points[&a].1 - sk.points[&c].1);
    let mut lines = Vec::new();
    let mut arcs = Vec::new();
    let mut circles = Vec::new();
    let mut record_ids = HashSet::new();
    let mut degree: HashMap<u32, usize> = HashMap::new();
    for ent in &ents {
        let Ent::S(cid, a, c, flag, tail) = ent else { continue };
        if *flag != 1 { continue; }
        if *cid == 0xFFFF_FFFF || *cid > 0xFFFF { return; }
        let (Some(pa), Some(pc)) = (point(*a), point(*c)) else { return };
        if tail[1] == 0xFFFE {
            let Some(ctr) = point(tail[0]) else { return };
            if ctr == pa || ctr == pc { return; }
            let r = dist(ctr, pa);
            if r < TOL || (dist(ctr, pc) - r).abs() > 1e-6 * r.max(1e-3) { return; }
            let key = ("arc", *cid as u16);
            if !record_ids.insert(key) { return; }
            if pa == pc { circles.push((ctr, r)); }
            else {
                arcs.push((pa, pc, ctr));
                *degree.entry(pa).or_default() += 1;
                *degree.entry(pc).or_default() += 1;
            }
        } else {
            if a == c || dist(pa, pc) < TOL { return; }
            if !record_ids.insert(("line", *cid as u16)) { return; }
            lines.push((pa, pc));
            *degree.entry(pa).or_default() += 1;
            *degree.entry(pc).or_default() += 1;
        }
    }
    if record_ids.is_empty() || (!degree.is_empty() && degree.values().any(|n| *n != 2)) || (degree.is_empty() && circles.is_empty()) {
        return;
    }

    // Segment flags are read later. Preserve a handle's construction line only
    // when an explicit straight record marks its ends as construction and no
    // normal record contradicts that flag.
    let pair = |a: u32, c: u32| (a.min(c), a.max(c));
    let mut construction_pairs = HashSet::new();
    let mut normal_pairs = HashSet::new();
    for ent in &ents {
        let Ent::S(_, a, c, flag, tail) = ent else { continue };
        if tail[1] == 0xFFFE || !matches!(*flag, 0 | 1) { continue; }
        let (Some(a), Some(c)) = (point(*a), point(*c)) else { continue };
        if a == c { continue; }
        if *flag == 1 { normal_pairs.insert(pair(a, c)); }
        else { construction_pairs.insert(pair(a, c)); }
    }
    construction_pairs.retain(|p| !normal_pairs.contains(p));

    let old_curve_of = sk.curve_of.clone();
    let mut aliases: IndexMap<(String, u16), String> = IndexMap::new();
    let mut keep_lines = Vec::new();
    let mut keep_arcs = Vec::new();
    let mut keep_circles = Vec::new();
    let mut keep_construction = std::collections::BTreeSet::new();
    let mut keep_construction_arcs = std::collections::BTreeSet::new();
    let mut keep_construction_circles = std::collections::BTreeSet::new();
    let index = |token: &str, prefix: char, len: usize| -> Option<usize> {
        let n = token.strip_prefix(prefix)?.parse::<usize>().ok()?;
        (n > 0 && n <= len).then_some(n - 1)
    };
    for i in 0..sk.lines.len() {
        let edge = sk.lines[i];
        let hit = lines.iter().position(|&(a, c)| (edge.0 == a && edge.1 == c) || (edge.0 == c && edge.1 == a));
        if let Some(n) = hit {
            for (key, token) in &old_curve_of {
                if index(token, 'l', sk.lines.len()) == Some(i) { aliases.insert(key.clone(), format!("l{}", n + 1)); }
            }
        } else if sk.construction.contains(&i) || construction_pairs.contains(&pair(edge.0, edge.1)) {
            keep_lines.push(edge);
            keep_construction.insert(lines.len() + keep_lines.len() - 1);
            for (key, token) in &old_curve_of {
                if index(token, 'l', sk.lines.len()) == Some(i) { aliases.insert(key.clone(), format!("l{}", lines.len() + keep_lines.len())); }
            }
        } else { return; }
        if !sk.curve_of.values().any(|token| index(token, 'l', sk.lines.len()) == Some(i)) && !sk.construction.contains(&i) && !construction_pairs.contains(&pair(edge.0, edge.1)) { return; }
    }
    for i in 0..sk.arcs.len() {
        let edge = sk.arcs[i];
        let hit = arcs.iter().position(|&(a, c, ctr)| (edge.0 == a && edge.1 == c || edge.0 == c && edge.1 == a) && (edge.2 == ctr || dist(edge.2, ctr) <= TOL));
        if let Some(n) = hit {
            for (key, token) in &old_curve_of {
                if index(token, 'a', sk.arcs.len()) == Some(i) { aliases.insert(key.clone(), format!("a{}", n + 1)); }
            }
        } else if sk.construction_arcs.contains(&i) {
            keep_arcs.push(edge);
            keep_construction_arcs.insert(arcs.len() + keep_arcs.len() - 1);
            for (key, token) in &old_curve_of {
                if index(token, 'a', sk.arcs.len()) == Some(i) { aliases.insert(key.clone(), format!("a{}", arcs.len() + keep_arcs.len())); }
            }
        } else { return; }
        if !sk.curve_of.values().any(|token| index(token, 'a', sk.arcs.len()) == Some(i)) && !sk.construction_arcs.contains(&i) { return; }
    }
    for i in 0..sk.circles.len() {
        let circle = sk.circles[i];
        let hit = circles.iter().position(|&(ctr, r)| circle.0 == ctr && (circle.1 - r).abs() <= 1e-6 * r.max(1e-3));
        if let Some(n) = hit {
            for (key, token) in &old_curve_of {
                if index(token, 'c', sk.circles.len()) == Some(i) { aliases.insert(key.clone(), format!("c{}", n + 1)); }
            }
        } else if sk.construction_circles.contains(&i) {
            keep_circles.push(circle);
            keep_construction_circles.insert(circles.len() + keep_circles.len() - 1);
            for (key, token) in &old_curve_of {
                if index(token, 'c', sk.circles.len()) == Some(i) { aliases.insert(key.clone(), format!("c{}", circles.len() + keep_circles.len())); }
            }
        } else { return; }
        if !sk.curve_of.values().any(|token| index(token, 'c', sk.circles.len()) == Some(i)) && !sk.construction_circles.contains(&i) { return; }
    }
    sk.lines = lines.clone(); sk.lines.extend(keep_lines);
    sk.arcs = arcs.clone(); sk.arcs.extend(keep_arcs);
    sk.circles = circles.clone(); sk.circles.extend(keep_circles);
    sk.construction = keep_construction;
    sk.construction_arcs = keep_construction_arcs;
    sk.construction_circles = keep_construction_circles;
    sk.curve_of = aliases;
    for ent in &ents {
        let Ent::S(cid, a, c, flag, tail) = ent else { continue };
        if *flag != 1 || *cid > 0xFFFF { continue; }
        let (Some(pa), Some(pc)) = (point(*a), point(*c)) else { continue };
        if tail[1] == 0xFFFE {
            let Some(ctr) = point(tail[0]) else { continue };
            let token = if pa == pc { format!("c{}", circles.iter().position(|x| x.0 == ctr).unwrap() + 1) }
                else { format!("a{}", arcs.iter().position(|x| (x.0 == pa && x.1 == pc || x.0 == pc && x.1 == pa) && x.2 == ctr).unwrap() + 1) };
            sk.srec_of.insert(("arc".into(), *cid as u16), token);
        } else {
            let n = lines.iter().position(|x| (x.0 == pa && x.1 == pc) || (x.0 == pc && x.1 == pa)).unwrap();
            sk.srec_of.insert(("line".into(), *cid as u16), format!("l{}", n + 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contour_selection_filters_geometry_and_its_relations() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([
            (1, (0.0, 0.0)),
            (2, (0.01, 0.0)),
            (3, (0.01, 0.01)),
            (4, (0.0, 0.01)),
            (5, (0.005, 0.005)),
            (6, (0.007, 0.005)),
        ]);
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1)];
        sk.circles = vec![(5, 0.002)];
        sk.curve_of.insert(("arc".into(), 7), "c1".into());
        sk.curve_of.insert(("line".into(), 1), "l1".into());
        sk.relations = vec![
            Relation { kind: 9, groups: vec![vec![Handle { cls: "arc".into(), id: 7 }]] },
            Relation { kind: 1, groups: vec![vec![Handle { cls: "line".into(), id: 1 }]] },
        ];
        let selected = select_sketch_loops(&sk, &[vec!["l1".into(), "l2".into(), "l3".into(), "l4".into()]]);
        assert_eq!(selected.lines.len(), 4);
        // the arc a relation names is kept (as construction) so the clone can carry the relation
        assert_eq!(selected.circles, [(5, 0.002)]);
        assert!(selected.construction_circles.contains(&0));
        assert_eq!(selected.relations.len(), 2);
        assert_eq!(selected.points.keys().copied().collect::<std::collections::BTreeSet<_>>(), [1, 2, 3, 4, 5].into());
    }

    #[test]
    fn external_point_beyond_legacy_scanner_window_is_merged() {
        let mut raw = vec![0u8; 160];
        raw[0..4].copy_from_slice(&7u32.to_le_bytes());
        raw[4..9].copy_from_slice(&[0xff, 0xff, 0x1f, 0, 1]);
        raw[9..17].copy_from_slice(&[0xff; 8]);
        raw[17..21].copy_from_slice(&[0, 0, 0x80, 0xbf]);
        raw[37..39].copy_from_slice(&[0x80, 0xbf]);
        let name = b"sgExternalPointWithALongClassName_c";
        let mut record = vec![0xff, 0xff, 1, 0, name.len() as u8, 0];
        record.extend(name);
        raw[39..39 + record.len()].copy_from_slice(&record);
        let at = 39 + record.len() + 20;
        raw[at..at + 2].copy_from_slice(&[0xf0, 0x3f]);
        raw[at + 10..at + 12].copy_from_slice(&[0x1e, 0]);
        raw[at + 12..at + 20].copy_from_slice(&0.005f64.to_le_bytes());
        raw[at + 20..at + 28].copy_from_slice(&0.006f64.to_le_bytes());
        raw.extend(ORIGIN_NAME);
        let mut sk = Sketch::new("S", 0);
        sk.end = raw.len();
        read_sketch(&raw, &Tags::new(), &mut sk, 0, raw.len(), None, false);
        assert_eq!(sk.points[&7], (0.005, 0.006));
        assert_eq!(sk.point_order, [7]);
        assert!(sk.origin_external);
    }

    pub(super) fn parameter(name: &str, value: f64) -> Vec<u8> {
        let mut out = vec![0xff, 0xfe, 0xff, name.len() as u8];
        out.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
        out.extend([0; 8]);
        out.extend([0xff; 4]);
        out.extend([0; 4]);
        out.extend([0xff, 0xfe, 0xff, 0, 0, 0]);
        out.extend(value.to_le_bytes());
        out
    }

    #[test]
    fn references_of_eight_bytes_are_read_like_those_of_twelve() {
        let (p, l) = (0x8010u16, 0x8020u16);
        let read = |zeros: usize| {
            let handle = |tag: u16, id: u16| [&tag.to_le_bytes()[..], &id.to_le_bytes(), &[0xff; 4], &vec![0; zeros]].concat();
            let mut raw = Vec::new();
            // a triangle: each point lists the two lines it is on
            for (id, (x, y), on) in [(1u32, (0.0f64, 0.0f64), [1, 3]), (2, (0.05, 0.0), [1, 2]), (3, (0.0, 0.03), [2, 3])] {
                raw.extend(id.to_le_bytes());
                raw.extend([0xff, 0xff, 0x1f, 0, 1]);
                raw.extend([0xff; 8]);
                raw.extend([0, 0, 0x80, 0xbf]);
                raw.extend([0; 16]);
                raw.extend([0x80, 0xbf, 0, 0, 4, 0]);
                raw.extend([0; 18]);
                raw.extend([0xf0, 0x3f, 0x1e, 0]);
                raw.extend(x.to_le_bytes());
                raw.extend(y.to_le_bytes());
                raw.extend([0, 0, 2, 0]);
                for n in on { raw.extend(handle(l, n)); }
                raw.extend([0, 0, 0xfe, 0xff, 0xff, 0xff]);
                raw.extend([0; 40]);
            }
            for (name, v, ids) in [("D1", 0.05, [0, 1]), ("D2", 0.03, [0, 2])] {
                raw.extend([0x99, 0x87, 0, 0, 0, 0, 0x88, 0x88, 4, 0x80]);
                raw.extend(parameter(name, v));
                for id in ids { raw.extend(handle(p, id)); }
                raw.extend([1, 0, 1, 0, 1, 0]);
            }
            raw.extend([1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0xfe, 0xff, 0, 0]);
            raw.extend(handle(l, 1));
            raw.extend([0; 8]);
            raw.extend([0xff; 8]);
            raw.extend([0; 40]);
            let tags: Tags = [(p as u32, "sgPointHandle".to_string()), (l as u32, "sgLineHandle".to_string())].into();
            let mut sk = Sketch::new("S", 0);
            sk.end = raw.len();
            read_sketch(&raw, &tags, &mut sk, 0, raw.len(), None, false);
            assert_eq!(sk.short_handles, zeros == 0);
            assert_eq!(sk.relations.len(), 1);
            assert_eq!(sk.relations[0].groups.iter().map(|g| g.iter().map(|h| (h.cls.as_str(), h.id)).collect::<Vec<_>>()).collect::<Vec<_>>(), [[("line", 1)]]);
            let mut lines: Vec<_> = sk.lines.iter().map(|&(a, b)| (a.min(b), a.max(b))).collect();
            lines.sort();
            (lines, sk.dims.iter().map(|d| (d.name.clone(), d.value)).collect::<Vec<_>>())
        };
        let want = (vec![(1, 2), (1, 3), (2, 3)], vec![("D1".to_string(), 0.05), ("D2".to_string(), 0.03)]);
        assert_eq!(read(4), want);
        assert_eq!(read(0), want);
    }

    #[test]
    fn a_round_value_is_read_in_the_older_parameter_layout_too() {
        let record = |zeros: usize, value: &[u8], number: u32| {
            let mut out = vec![4, 0x80, 0xff, 0xfe, 0xff, 2, b'D', 0, b'1', 0];
            out.extend([0; 8]);
            out.extend([0xff; 4]);
            out.extend(vec![0; zeros]);
            out.extend(value);
            out.extend([0; 3]);
            out.extend(number.to_le_bytes());
            out.extend([0; 14]);
            out
        };
        for v in [0.5f64, 0.25, 0.0, -0.125, 2.0, 0.0127] {
            for zeros in [2, 6] {
                assert_eq!(param_value(&record(zeros, &v.to_le_bytes(), 47), 0), Some(v), "{zeros}");
            }
        }
        // a number of copies in the newer layout is not taken for a size of the older one
        let copies = record(6, &5u32.to_le_bytes(), 47);
        assert!(param_value(&copies, 0).unwrap().abs() < 1e-80);
        // cut off after the value, as before
        assert_eq!(param_value(&record(6, &0.5f64.to_le_bytes(), 47)[..36], 0), Some(0.5));
    }

    #[test]
    fn an_earlier_size_under_the_name_of_a_number_of_copies_is_dropped() {
        let read = |records: &[Vec<u8>]| {
            let raw = [b"\xff\xff\x01\0\x0c\0sgPntPntDist\0\0\0\0\x88\x88\x04\x80".to_vec(), records.concat()].concat();
            let mut sk = Sketch::new("S", 0);
            sk.end = raw.len();
            read_sketch(&raw, &Tags::new(), &mut sk, 0, raw.len(), None, false);
            (sk.dims.iter().map(|d| (d.name.clone(), d.value)).collect::<Vec<_>>(), sk.counts.get("D1").copied())
        };
        let mut size = parameter("D1", 0.016);
        for id in [0u16, 1] {
            size.extend([0x10, 0x80]);
            size.extend(id.to_le_bytes());
            size.extend([0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
        }
        let copies = [vec![0x99, 0x87, 0, 0, 0, 0, 0x88, 0x88, 4, 0x80], parameter("D1", f64::from_le_bytes([5, 0, 0, 0, 0, 0, 0, 0x37]))].concat();
        assert_eq!(read(&[size.clone()]), (vec![("D1".to_string(), 0.016)], None));
        assert_eq!(read(&[size.clone(), copies.clone()]), (vec![], Some(5)));
        assert_eq!(read(&[copies, size]).1, None); // the last record is the current one
    }

    #[test]
    fn the_last_record_of_a_dimension_is_its_current_state() {
        // a run per name: (value, handles); 0x8010 names a point here, 0x8020 a line
        let state = |name: &str, value: f64, handles: [(u16, u16); 2]| {
            let mut out = vec![0x99, 0x87, 0, 0, 0, 0, 0x88, 0x88, 4, 0x80];
            out.extend(parameter(name, value));
            for (tag, id) in handles {
                out.extend(tag.to_le_bytes());
                out.extend(id.to_le_bytes());
                out.extend([0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
            }
            out
        };
        let (p, l) = (0x8010, 0x8020);
        let sketch = || {
            let mut sk = Sketch::new("S", 0);
            sk.points.extend([(10, (0.0, 0.0)), (20, (0.1, 0.0)), (30, (0.1, 0.04)), (40, (0.0, 0.04))]);
            sk.raw_point_ids = vec![Some(10), Some(20), Some(30), Some(40)];
            sk.record_lines = vec![Some((10, 20, false, false)), Some((30, 40, false, false)), Some((20, 30, false, false))];
            sk
        };
        let tags: Tags = [(0x8020, "sgLineHandle".to_string())].into();
        let first = [state("D1", 0.1, [(p, 0), (p, 1)]), state("D1", 0.03, [(l, 0), (l, 1)]), state("D1", 0.04, [(l, 0), (l, 1)]),
                     state("D2", 0.1, [(l, 2), (p, 0)]), state("D3", std::f64::consts::FRAC_PI_2, [(l, 0), (l, 2)])].concat();
        let read = |raw: &[u8], known: Vec<Dim>| {
            let mut sk = sketch();
            sk.dims = known;
            current_dimensions(raw, &tags, &mut sk, 0, raw.len());
            sk.dims.iter().map(|d| (d.name.clone(), d.cls.clone(), d.value, d.handles.iter().map(|h| h.id).collect::<Vec<_>>())).collect::<Vec<_>>()
        };
        let old = |value| vec![Dim { name: "D1".into(), cls: "sgPntPntDist".into(), value, handles: vec![] }];
        let want = |rows: &[(&str, &str, f64, &[u32])]| rows.iter().map(|(n, c, v, h)| (n.to_string(), c.to_string(), *v, h.to_vec())).collect::<Vec<_>>();
        let rest: [(&str, &str, f64, &[u32]); 2] = [("D2", "sgPntLineDist", 0.1, &[0, 2]), ("D3", "sgAnglDim", std::f64::consts::FRAC_PI_2, &[0, 2])];
        assert_eq!(read(&first, old(0.1)), want(&[("D1", "sgLLDist", 0.04, &[0, 1]), rest[0], rest[1]]));
        // one already read with the current value stays as it was read
        assert_eq!(read(&first, old(0.04))[0], want(&[("D1", "sgPntPntDist", 0.04, &[])])[0]);
        // a current state that is not understood is kept over an earlier one, for the writer to leave out
        let raw = [first.clone(), state("D1", 0.07, [(l, 0), (l, 1)])].concat();
        assert_eq!(read(&raw, old(0.1))[0], want(&[("D1", "sgLLDist", 0.07, &[0, 1])])[0]);
        // where they mostly measure something else, the numbers mean something else
        let raw = [state("D1", 0.07, [(l, 0), (l, 1)]), state("D2", 0.1, [(l, 2), (p, 0)])].concat();
        assert_eq!(read(&raw, old(0.1)), want(&[("D1", "sgPntPntDist", 0.1, &[])]));
    }

    #[test]
    fn untyped_dimension_uses_saved_positions_and_exact_value() {
        let mut raw = parameter("D9", 0.0365125);
        for id in [0u16, 1] {
            raw.extend(0x80b4u16.to_le_bytes());
            raw.extend(id.to_le_bytes());
            raw.extend([0xff; 4]);
            raw.extend([0; 4]);
        }
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(20, (0.0, 0.0)), (24, (0.0, 0.0365125))]);
        sk.point_order = vec![20, 24];
        sk.end = raw.len();
        let tags = [(0x80b4, "sgPointHandle".to_string())].into();
        read_dimensions(&raw, &tags, &tags, &mut sk, 0, raw.len());
        assert_eq!(sk.dims, [Dim { name: "D9".into(), cls: "sgPntPntDist".into(), value: 0.0365125,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 0 }, Handle { cls: "sgPointHandle".into(), id: 1 }] }]);
    }

    #[test]
    fn a_relation_no_longer_in_force_only_ends_the_one_before() {
        let relation = |kind: u32, dead: u8, ids: &[u16]| {
            let mut r = kind.to_le_bytes().to_vec();
            r.extend([2, 0, dead, 0, 0, 0, 0, 0, 0xfe, 0xff, 0, 0]);
            for id in ids {
                r.extend(0x80b4u16.to_le_bytes());
                r.extend(id.to_le_bytes());
                r.extend([0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
            }
            r
        };
        let raw = [relation(13, 0, &[3, 2, 0]), relation(13, 1, &[4, 5, 6]), relation(26, 1, &[7, 8]), relation(9, 0, &[1, 2])].concat();
        let mut sk = Sketch::new("S", 0);
        read_relations(&raw, &[(0x80b4, "sgPointHandle".to_string())].into(), &mut sk, 0, raw.len());
        let got: Vec<(u32, Vec<Vec<u32>>)> = sk.relations.iter()
            .map(|r| (r.kind, r.groups.iter().map(|g| g.iter().map(|h| h.id).collect()).collect())).collect();
        assert_eq!(got, [(13, vec![vec![3, 2, 0]]), (9, vec![vec![1, 2]])]);
    }

    #[test]
    fn a_point_handle_tag_without_a_handle_class_is_read_as_points_where_a_relation_needs_points() {
        let relation = |kind: u32, handles: &[(u16, u16)]| {
            let mut r = kind.to_le_bytes().to_vec();
            r.extend([2, 0, 0, 0, 0, 0, 0, 0, 0xfe, 0xff, 0, 0]);
            for (tag, id) in handles {
                r.extend(tag.to_le_bytes());
                r.extend(id.to_le_bytes());
                r.extend([0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
            }
            r
        };
        let tags: Tags = [(0x80b4, "sgLineHandle".to_string()), (0x80aa, "moOriginProfileFeature_c".to_string())].into();
        let kinds = |raw: Vec<u8>| {
            let mut sk = Sketch::new("S", 0);
            read_relations(&raw, &tags, &mut sk, 0, raw.len());
            sk.relations.iter().map(|r| r.groups[0].iter().map(|h| h.cls.clone()).collect::<Vec<_>>()).collect::<Vec<_>>()
        };
        for tag in [0x80aa, 0x8099] {
            let got = kinds([relation(26, &[(tag, 1), (tag, 2)]), relation(9, &[(0x80b4, 0), (tag, 3)])].concat());
            assert_eq!(got, [["point", "point"], ["line", "point"]]);
        }
        // nothing that needs a point there, or a use as a curve: left as it was read
        assert_eq!(kinds(relation(9, &[(0x80b4, 0), (0x8099, 3)])), [["line", "?"]]);
        let got = kinds([relation(12, &[(0x8099, 1), (0x80b4, 0)]), relation(4, &[(0x8099, 2)])].concat());
        assert_eq!(got[1], ["?"]);
    }

    #[test]
    fn drifted_point_tag_is_estimated_from_saved_relation_handles() {
        let mut raw = 9u32.to_le_bytes().to_vec();
        raw.extend(2u32.to_le_bytes());
        raw.extend([0; 4]);
        raw.extend([0xfe, 0xff, 0, 0]);
        raw.extend(0x9000u16.to_le_bytes());
        raw.extend(0u16.to_le_bytes());
        raw.extend([0xff; 4]);
        raw.extend([0; 4]);
        raw.extend(parameter("D9", 0.0365125));
        for id in [0u16, 1] {
            raw.extend(0x9000u16.to_le_bytes());
            raw.extend(id.to_le_bytes());
            raw.extend([0xff; 4]);
            raw.extend([0; 4]);
        }
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(20, (0.0, 0.0)), (24, (0.0, 0.0365125))]);
        sk.point_order = vec![20, 24];
        sk.end = raw.len();
        let learned = [(0x9000, "moCompRefPlane".to_string()), (0x9002, "sgLineHandle".to_string())].into();
        let declared = [(0x8000, "sgPointHandle".to_string()), (0x8002, "sgLineHandle".to_string())].into();
        read_dimensions(&raw, &learned, &declared, &mut sk, 0, raw.len());
        assert_eq!(sk.dims[0].cls, "sgPntPntDist");
        assert_eq!(sk.dims[0].value, 0.0365125);
    }

    #[test]
    fn legacy_points_require_matching_records_and_measure() {
        let mut raw = b"prefix".to_vec();
        for id in [0u16, 1] {
            raw.extend(0x8228u16.to_le_bytes());
            raw.extend(id.to_le_bytes());
            raw.extend([0xff; 4]);
        }
        raw.extend([1u8, 0].repeat(3)); raw.extend([0; 4]);
        let tags = [(0x8228, "sgPointHandle".to_string())].into();
        let records = [(7, 0.0, 0.0, true), (11, 0.003, 0.004, true)];
        let order = [7, 11];
        let points = [(7, (0.0, 0.0)), (11, (0.003, 0.004))].into_iter().collect();
        let read = |cls, value, end| legacy_dimension_points(&raw, &tags, 0, end, &records, &order, &points, cls, value);
        let expected = [Handle { cls: "sgPointHandle".into(), id: 0 }, Handle { cls: "sgPointHandle".into(), id: 1 }];
        assert_eq!(read("sgPntPntDist", 0.005, raw.len()), expected);
        assert_eq!(read("sgPntPntHorDist", 0.003, raw.len()), expected);
        assert_eq!(read("sgPntPntVertDist", 0.004, raw.len()), expected);
        assert!(read("sgPntPntDist", 0.004, raw.len()).is_empty());
        assert!(read("sgPntPntDist", 0.005, raw.len() - 1).is_empty());
        let wrong_tags = [(0x8228, "sgLineHandle".to_string())].into();
        assert!(legacy_dimension_points(&raw, &wrong_tags, 0, raw.len(), &records, &order, &points, "sgPntPntDist", 0.005).is_empty());
        let mut missing = records; missing[1].3 = false;
        assert!(legacy_dimension_points(&raw, &tags, 0, raw.len(), &missing, &order, &points, "sgPntPntDist", 0.005).is_empty());
    }

    #[test]
    fn legacy_lines_require_one_measured_pair() {
        let tags = [(0x8228, "sgPointHandle".to_string()), (0x8231, "sgLineHandle".to_string())].into();
        let record = |a: (u16,u16), c: (u16,u16)| {
            let mut b = Vec::new();
            for (tag, id) in [a, c] {
                b.extend(tag.to_le_bytes()); b.extend(id.to_le_bytes()); b.extend([0xff; 4]);
            }
            b.extend([1u8, 0].repeat(3)); b.extend([0; 4]);
            b
        };
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1,(0.0,0.0)), (2,(1.0,0.0)), (3,(0.0,0.005)), (4,(1.0,0.005))]);
        sk.lines = vec![(1,2), (3,4)];
        sk.curve_of.insert(("line".into(),1), "l1".into());
        sk.curve_of.insert(("line".into(),3), "l2".into());
        let raw = [(1,0.0,0.0,true)];
        let b = record((0x8231,0),(0x8231,2));
        assert_eq!(legacy_dimension_lines(&b, &tags, 0, b.len(), &raw, &[1], &sk, "sgLLDist", 0.005),
                   [Handle { cls: "sgLineHandle".into(), id: 1 }, Handle { cls: "sgLineHandle".into(), id: 3 }]);
        let b = record((0x8228,0),(0x8231,2));
        assert_eq!(legacy_dimension_lines(&b, &tags, 0, b.len(), &raw, &[1], &sk, "sgPntLineDist", 0.005),
                   [Handle { cls: "sgPointHandle".into(), id: 0 }, Handle { cls: "sgLineHandle".into(), id: 3 }]);
        sk.points.extend([(5,(0.0,-0.005)), (6,(1.0,-0.005))]);
        sk.lines.push((5,6)); sk.curve_of.insert(("line".into(),2), "l3".into());
        assert!(legacy_dimension_lines(&b, &tags, 0, b.len(), &raw, &[1], &sk, "sgPntLineDist", 0.005).is_empty());
    }

    #[test]
    fn legacy_lines_can_reference_saved_curve_records() {
        let tags = [(0x8231, "sgLineHandle".to_string())].into();
        let mut b = Vec::new();
        for id in [0u16, 2] {
            b.extend(0x8231u16.to_le_bytes()); b.extend(id.to_le_bytes()); b.extend([0xff; 4]);
        }
        b.extend([1u8, 0].repeat(3)); b.extend([0; 4]);
        let mut sk = Sketch::new("Sketch", 0);
        sk.points.extend([(1,(0.0,0.0)), (2,(1.0,0.0)), (3,(0.0,0.005)), (4,(1.0,0.005))]);
        sk.lines.push((1,2));
        sk.curve_of.insert(("line".into(),1), "l1".into());
        sk.srec_geom.insert(("line".into(),2), (3,4,None));
        let read = |sk: &Sketch, value| legacy_dimension_lines(&b, &tags, 0, b.len(), &[], &[], sk, "sgLLDist", value);
        assert_eq!(read(&sk, 0.005), [Handle { cls: "sgLineHandle".into(), id: 1 },
                                      Handle { cls: "sgLineHandle".into(), id: 2 }]);
        assert!(read(&sk, 0.004).is_empty());
        sk.points.extend([(5,(0.0,-0.005)), (6,(1.0,-0.005))]);
        sk.lines.push((5,6)); sk.curve_of.insert(("line".into(),3), "l2".into());
        assert_eq!(read(&sk, 0.005), [Handle { cls: "sgLineHandle".into(), id: 1 },
                                      Handle { cls: "sgLineHandle".into(), id: 3 }]);
        sk.points.insert(5, (0.0, 0.01)); sk.points.insert(6, (1.0, 0.01));
        sk.srec_geom.insert(("line".into(), 0), (5,6,None));
        assert!(read(&sk, 0.005).is_empty());
    }

    #[test]
    fn dimension_handles_stop_after_the_first_contiguous_run() {
        let mut raw = parameter("D5", 0.004);
        for id in [8u16] {
            raw.extend(0x80c9u16.to_le_bytes());
            raw.extend(id.to_le_bytes());
            raw.extend([0xff; 4]);
            raw.extend([0; 4]);
        }
        raw.push(0);
        raw.extend(0x80c9u16.to_le_bytes());
        raw.extend(9u16.to_le_bytes());
        raw.extend([0xff; 4]);
        raw.extend([0; 4]);
        let parameters = parameter_records(&raw, 0, raw.len());
        let tags = [(0x80c9, "sgArcHandle".to_string())].into();
        let handles = dimension_handles(&raw, &tags, parameters[0].0, raw.len(), &parameters, false);
        assert_eq!(handles, [Handle { cls: "sgArcHandle".into(), id: 8 }]);
    }

    #[test]
    fn untyped_parallel_line_distance_is_recovered() {
        let mut raw = parameter("D4", 0.003);
        for id in [2u16, 1] {
            raw.extend(0x81cbu16.to_le_bytes());
            raw.extend(id.to_le_bytes());
            raw.extend([0xff; 4]);
            raw.extend([0; 4]);
        }
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.003)), (4, (0.010, 0.003))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 2), "l1".into()), (("line".into(), 1), "l2".into())]);
        sk.end = raw.len();
        let tags = [(0x81cb, "sgLineHandle".to_string())].into();
        read_dimensions(&raw, &tags, &tags, &mut sk, 0, raw.len());
        assert_eq!(sk.dims, [Dim { name: "D4".into(), cls: "sgLLDist".into(), value: 0.003,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 2 }, Handle { cls: "sgLineHandle".into(), id: 1 }] }]);
    }

    #[test]
    fn untyped_point_line_distance_is_recovered() {
        let mut raw = parameter("D5", 0.005);
        raw.extend(0x80aau16.to_le_bytes());
        raw.extend(0u16.to_le_bytes());
        raw.extend([0xff; 4]);
        raw.extend([0; 4]);
        raw.extend(0x81cbu16.to_le_bytes());
        raw.extend(2u16.to_le_bytes());
        raw.extend([0xff; 4]);
        raw.extend([0; 4]);
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.005, 0.0)), (4, (0.005, 0.004))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.insert(("line".into(), 2), "l2".into());
        sk.point_order = vec![1, 2, 3, 4];
        sk.end = raw.len();
        let tags = [(0x80aa, "moOriginProfileFeature_c".to_string()), (0x81cb, "sgLineHandle".to_string())].into();
        read_dimensions(&raw, &tags, &tags, &mut sk, 0, raw.len());
        assert_eq!(sk.dims, [Dim { name: "D5".into(), cls: "sgPntLineDist".into(), value: 0.005,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 0 }, Handle { cls: "sgLineHandle".into(), id: 2 }] }]);
    }

    #[test]
    fn sg_sketch_operands_are_normalized_to_saved_points() {
        let class = b"sgPntPntDist";
        let mut raw = vec![0xff, 0xff, 1, 0, class.len() as u8, 0];
        raw.extend(class);
        raw.extend(parameter("D3", 0.005));
        for id in [1u16, 2] {
            raw.extend(0x80ddu16.to_le_bytes());
            raw.extend(id.to_le_bytes());
            raw.extend([0xff; 4]);
            raw.extend([0; 4]);
        }
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(9, (0.0, 0.0)), (20, (0.0, 0.0)), (4, (0.005, 0.0))]);
        sk.point_order = vec![9, 20, 4];
        sk.end = raw.len();
        let tags = [(0x80dd, "sgSketch".to_string())].into();
        read_dimensions(&raw, &tags, &tags, &mut sk, 0, raw.len());
        assert_eq!(sk.dims, [Dim { name: "D3".into(), cls: "sgPntPntDist".into(), value: 0.005,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 1 }, Handle { cls: "sgPointHandle".into(), id: 2 }] }]);
    }

    #[test]
    fn relation_intersections_can_define_a_construction_circle() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.003, 0.004)), (3, (0.003, -0.004)), (4, (0.006, 0.0)), (6, (0.003, 0.0))]);
        sk.circles = vec![(1, 0.005), (4, 0.005)];
        sk.curve_of.extend([(("arc".into(), 1), "c1".into()), (("arc".into(), 2), "c2".into())]);
        sk.relations = vec![Relation { kind: 13, groups: vec![
            vec![Handle { cls: "arc".into(), id: 7 }, Handle { cls: "arc".into(), id: 1 }, Handle { cls: "point".into(), id: 1 }],
            vec![Handle { cls: "arc".into(), id: 7 }, Handle { cls: "arc".into(), id: 2 }, Handle { cls: "point".into(), id: 2 }],
        ] }];
        sk.dims = vec![Dim { name: "D7".into(), cls: "sgCircleDim".into(), value: 0.008,
            handles: vec![Handle { cls: "sgArcHandle".into(), id: 7 }] }];
        sk.diameter_names.insert("D7".into());
        recover_dimension_circles(&mut sk);
        assert_eq!(sk.circles.last().copied(), Some((6, 0.004)));
        assert_eq!(sk.curve_of.get(&("arc".to_string(), 7)).map(String::as_str), Some("c3"));
        assert_eq!(sk.construction_circles.into_iter().collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn repeated_dimension_uses_its_current_parameter_and_own_handles() {
        let class = b"sgPntPntDist";
        let mut raw = vec![0xff, 0xff, 1, 0, class.len() as u8, 0];
        raw.extend(class);
        raw.extend(parameter("D3", 0.010));
        raw.extend(parameter("D3", 0.038));
        for id in [5u16, 4] {
            raw.extend(0x80b4u16.to_le_bytes());
            raw.extend(id.to_le_bytes());
            raw.extend([0xff; 4]);
            raw.extend([0; 4]);
        }
        raw.extend(0x81cbu16.to_le_bytes());
        raw.extend(0u16.to_le_bytes());
        raw.extend([0xff; 4]);
        raw.extend([0; 4]);
        let mut sk = Sketch::new("S", 0);
        sk.end = raw.len();
        let tags = [(0x80b4, "sgPointHandle".to_string()), (0x81cb, "sgLineHandle".to_string())].into();
        read_dimensions(&raw, &tags, &tags, &mut sk, 0, raw.len());
        assert_eq!(sk.dims.len(), 1);
        assert_eq!(sk.dims[0].name, "D3");
        assert_eq!(sk.dims[0].value, 0.038);
        assert_eq!(sk.dims[0].handles, [Handle { cls: "sgPointHandle".into(), id: 5 }, Handle { cls: "sgPointHandle".into(), id: 4 }, Handle { cls: "sgLineHandle".into(), id: 0 }]);
    }

    #[test]
    fn later_dimension_object_inherits_the_explicit_class() {
        let class = b"sgPntPntDist";
        let mut raw = vec![0xff, 0xff, 1, 0, class.len() as u8, 0];
        raw.extend(class);
        raw.extend(parameter("D1", 0.010));
        for id in [1u16, 2] {
            raw.extend(0x80b4u16.to_le_bytes());
            raw.extend(id.to_le_bytes());
            raw.extend([0xff; 4]);
            raw.extend([0; 4]);
        }
        raw.extend(0x8123u16.to_le_bytes());
        raw.extend([0; 4]);
        raw.extend([0xf2, 0x81, 0xe1, 0x80]);
        raw.extend(parameter("D2", 0.020));
        for id in [3u16, 4] {
            raw.extend(0x80b4u16.to_le_bytes());
            raw.extend(id.to_le_bytes());
            raw.extend([0xff; 4]);
            raw.extend([0; 4]);
        }
        raw.extend(0x8124u16.to_le_bytes());
        raw.extend([0; 4]);
        raw.extend([0xf2, 0x81, 0xe1, 0x80]);
        raw.extend(parameter("D3", 0.030));
        for id in [5u16, 6] {
            raw.extend(0x81cbu16.to_le_bytes());
            raw.extend(id.to_le_bytes());
            raw.extend([0xff; 4]);
            raw.extend([0; 4]);
        }
        let mut sk = Sketch::new("S", 0);
        sk.end = raw.len();
        let tags = [(0x80b4, "sgPointHandle".to_string()), (0x81cb, "sgLineHandle".to_string())].into();
        read_dimensions(&raw, &tags, &tags, &mut sk, 0, raw.len());
        assert_eq!(sk.dims.iter().map(|d| (d.name.as_str(), d.cls.as_str(), d.value)).collect::<Vec<_>>(), [("D1", "sgPntPntDist", 0.010), ("D2", "sgPntPntDist", 0.020)]);
        assert_eq!(sk.dims[1].handles, [Handle { cls: "sgPointHandle".into(), id: 3 }, Handle { cls: "sgPointHandle".into(), id: 4 }]);
    }

    #[test]
    fn contour_filter_keeps_a_valid_reference_and_renumbers_it() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.0, 0.070)), (3, (0.123, 0.456)), (4, (0.009, 0.008)), (5, (-0.005, 0.070)), (6, (0.005, 0.070))]);
        sk.lines = vec![(1, 2), (3, 4), (5, 6)];
        sk.curve_of.extend([( (String::from("line"), 1), "l1".into()), (("line".into(), 2), "l2".into()), (("line".into(), 3), "l3".into())]);
        sk.dims = vec![Dim { name: "D4".into(), cls: "sgPntLineDist".into(), value: 0.070,
                             handles: vec![Handle { cls: "sgPointHandle".into(), id: 0 }, Handle { cls: "sgLineHandle".into(), id: 3 }] }];
        sk.relations = vec![Relation { kind: 4, groups: vec![vec![Handle { cls: "point".into(), id: 2 }]] }];
        let selected = select_sketch_loops(&sk, &[vec!["l1".into()]]);
        assert_eq!(selected.curve_of.get(&("line".into(), 3)).map(String::as_str), Some("l2"));
        assert!(selected.construction.contains(&1));
        // the relation's point is kept under every numbering reading (2, 3 and the order slots)
        assert_eq!(selected.points.keys().copied().collect::<std::collections::BTreeSet<_>>(), [1, 2, 3, 5, 6].into());
        // and the relation survives filtering; the writer's checks decide whether it is written
        assert_eq!(selected.relations.len(), 1);
    }

    #[test]
    fn reference_line_recovers_from_two_incidence_points() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.003)), (4, (0.010, 0.003)), (5, (0.020, 0.0))]);
        sk.lines = vec![(1, 2)];
        sk.curve_of.insert(("line".into(), 1), "l1".into());
        sk.relations = vec![Relation { kind: 9, groups: vec![
            vec![Handle { cls: "point".into(), id: 2 }, Handle { cls: "line".into(), id: 9 }],
            vec![Handle { cls: "point".into(), id: 3 }, Handle { cls: "line".into(), id: 9 }],
        ] }];
        sk.dims = vec![Dim { name: "D1".into(), cls: "sgLLDist".into(), value: 0.003,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 1 }, Handle { cls: "sgLineHandle".into(), id: 9 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        recover_dimension_lines(&mut sk);
        assert_eq!(sk.curve_of.clone().into_iter().collect::<Vec<_>>(), [(("line".into(), 1), "l1".into()), (("line".into(), 9), "l2".into())]);
        assert_eq!(sk.lines, [(1, 2), (3, 4)]);
        assert_eq!(sk.construction, [1].into());
        crate::design::sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D1");
    }

    #[test]
    fn symmetric_reference_requires_two_dimensioned_pairs() {
        let mut sk = Sketch::new("S", 0);
        for (i, x) in [-0.25, 0.25, -0.175, 0.175].into_iter().enumerate() {
            let (a, b) = (2 * i as u32 + 1, 2 * i as u32 + 2);
            sk.points.insert(a, (x, 0.0));
            sk.points.insert(b, (x, 0.4));
            sk.lines.push(if i % 2 == 0 { (a, b) } else { (b, a) });
            sk.curve_of.insert(("line".into(), i as u16 + 1), format!("l{}", i + 1));
        }
        sk.dims = [("D1", 0.25, 0, 1), ("D2", 0.5, 1, 2),
                   ("D4", 0.175, 0, 3), ("D5", 0.35, 3, 4)].into_iter().map(|(name, value, a, b)| Dim {
            name: name.into(), cls: "sgLLDist".into(), value,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: a }, Handle { cls: "sgLineHandle".into(), id: b }],
        }).collect();
        let mut incomplete = sk.clone();
        incomplete.dims.pop();
        recover_symmetric_dimension_lines(&mut incomplete);
        assert_eq!(incomplete.lines.len(), 4);
        recover_symmetric_dimension_lines(&mut sk);
        assert_eq!(sk.curve_of.get(&("line".into(), 0)).map(String::as_str), Some("l5"));
        assert_eq!(sk.construction, [4].into());
        let (a, b) = sk.lines[4];
        assert!(sk.points[&a].0.abs() < 1e-9);
        assert!(hypot(sk.points[&a], sk.points[&b]) > 0.1);
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        crate::design::sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params.len(), 4);
    }

    #[test]
    fn reference_line_recovers_from_orientation_and_intersection() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.005, -0.001)), (4, (0.005, 0.001)), (5, (0.005, 0.004))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 1), "l1".into()), (("line".into(), 2), "l2".into())]);
        sk.relations = vec![
            Relation { kind: 4, groups: vec![vec![Handle { cls: "line".into(), id: 9 }]] },
            Relation { kind: 13, groups: vec![vec![Handle { cls: "point".into(), id: 4 }, Handle { cls: "line".into(), id: 9 }, Handle { cls: "line".into(), id: 2 }]] },
        ];
        sk.dims = vec![Dim { name: "D1".into(), cls: "sgLLDist".into(), value: 0.004,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 1 }, Handle { cls: "sgLineHandle".into(), id: 9 }] }];
        recover_dimension_lines(&mut sk);
        assert_eq!(sk.curve_of.get(&("line".into(), 9)).map(String::as_str), Some("l3"));
        let &(a, b) = sk.lines.last().unwrap();
        assert!(a == 5 || b == 5);
        assert_eq!([sk.points[&a].1, sk.points[&b].1], [0.004, 0.004]);
        assert_eq!(sk.construction, [2].into());
    }

    #[test]
    fn reference_line_intersection_requires_incidence_on_the_other_line() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.005, -0.001)), (4, (0.005, 0.001)), (5, (0.006, 0.004)), (6, (0.007, 0.004))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 1), "l1".into()), (("line".into(), 2), "l2".into())]);
        sk.relations = vec![
            Relation { kind: 4, groups: vec![vec![Handle { cls: "line".into(), id: 9 }]] },
            Relation { kind: 13, groups: vec![vec![Handle { cls: "point".into(), id: 5 }, Handle { cls: "line".into(), id: 9 }, Handle { cls: "line".into(), id: 2 }]] },
        ];
        sk.dims = vec![Dim { name: "D1".into(), cls: "sgLLDist".into(), value: 0.004,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 1 }, Handle { cls: "sgLineHandle".into(), id: 9 }] }];
        recover_dimension_lines(&mut sk);
        assert!(!sk.curve_of.contains_key(&("line".into(), 9)));
        assert_eq!(sk.lines.len(), 2);
    }

    #[test]
    fn reference_lines_recover_jointly() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.003)), (4, (0.010, 0.003))]);
        sk.relations = vec![Relation { kind: 9, groups: vec![
            vec![Handle { cls: "point".into(), id: 0 }, Handle { cls: "line".into(), id: 10 }],
            vec![Handle { cls: "point".into(), id: 1 }, Handle { cls: "line".into(), id: 10 }],
            vec![Handle { cls: "point".into(), id: 2 }, Handle { cls: "line".into(), id: 20 }],
            vec![Handle { cls: "point".into(), id: 3 }, Handle { cls: "line".into(), id: 20 }],
        ] }];
        sk.dims = vec![Dim { name: "D1".into(), cls: "sgLLDist".into(), value: 0.003,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 10 }, Handle { cls: "sgLineHandle".into(), id: 20 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        recover_dimension_lines(&mut sk);
        assert_eq!(sk.lines, [(1, 2), (3, 4)]);
        assert_eq!(sk.construction, [0, 1].into());
        assert_eq!(sk.curve_of.clone().into_iter().collect::<Vec<_>>(), [(("line".into(), 10), "l1".into()), (("line".into(), 20), "l2".into())]);
        crate::design::sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D1");
    }

    #[test]
    fn independent_reference_line_pairs_recover_separately() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.003)), (4, (0.010, 0.003)),
            (101, (0.0, 0.020)), (102, (0.010, 0.020)), (103, (0.0, 0.025)), (104, (0.010, 0.025))]);
        sk.relations = vec![Relation { kind: 9, groups: [(0, 10), (1, 10), (2, 20), (3, 20),
            (100, 30), (101, 30), (102, 40), (103, 40)].into_iter().map(|(p, l)| vec![
                Handle { cls: "point".into(), id: p }, Handle { cls: "line".into(), id: l }]).collect() }];
        sk.dims = [("D1", 0.003, 10, 20), ("D2", 0.005, 30, 40)].into_iter().map(|(name, value, a, b)| Dim {
            name: name.into(), cls: "sgLLDist".into(), value,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: a }, Handle { cls: "sgLineHandle".into(), id: b }],
        }).collect();
        recover_dimension_lines(&mut sk);
        assert_eq!(sk.lines, [(1, 2), (3, 4), (101, 102), (103, 104)]);
        assert_eq!(sk.construction, [0, 1, 2, 3].into());
    }

    #[test]
    fn joint_reference_lines_check_other_saved_dimensions() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.003)), (4, (0.010, 0.003)),
            (5, (0.0, 0.007)), (6, (0.010, 0.007))]);
        sk.lines = vec![(5, 6)];
        sk.curve_of.insert(("line".into(), 1), "l1".into());
        sk.relations = vec![Relation { kind: 9, groups: [(0, 10), (1, 10), (2, 20), (3, 20)].into_iter().map(|(p, l)| vec![
            Handle { cls: "point".into(), id: p }, Handle { cls: "line".into(), id: l }]).collect() }];
        sk.dims = [("D1", 0.003, 10, 20), ("D2", 0.099, 1, 10)].into_iter().map(|(name, value, a, b)| Dim {
            name: name.into(), cls: "sgLLDist".into(), value,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: a }, Handle { cls: "sgLineHandle".into(), id: b }],
        }).collect();
        recover_dimension_lines(&mut sk);
        assert_eq!(sk.lines, [(5, 6)]);
        assert_eq!(sk.curve_of.len(), 1);
    }

    #[test]
    fn reference_line_rejects_multiple_dimension_valid_readings() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0015)), (2, (0.010, 0.0015)), (3, (0.0, 0.0)), (4, (0.010, 0.0)), (5, (0.0, 0.003)), (6, (0.010, 0.003))]);
        sk.lines = vec![(1, 2)];
        sk.point_order = vec![1, 2, 5, 6, 3, 4];
        sk.curve_of.insert(("line".into(), 1), "l1".into());
        sk.relations = vec![Relation { kind: 9, groups: vec![
            vec![Handle { cls: "point".into(), id: 2 }, Handle { cls: "line".into(), id: 9 }],
            vec![Handle { cls: "point".into(), id: 3 }, Handle { cls: "line".into(), id: 9 }],
        ] }];
        sk.dims = vec![Dim { name: "D1".into(), cls: "sgLLDist".into(), value: 0.0015,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 1 }, Handle { cls: "sgLineHandle".into(), id: 9 }] }];
        recover_dimension_lines(&mut sk);
        assert_eq!(sk.curve_of.into_iter().collect::<Vec<_>>(), [(("line".into(), 1), "l1".into())]);
        assert_eq!(sk.lines, [(1, 2)]);
        assert!(sk.construction.is_empty());
    }
}

#[cfg(test)]
mod segment_tests {
    // F-039: segment records number their end points by file age (see the Python test_segments).
    use super::tests::parameter;
    use super::*;

    /// One segment record: u32 curve id, `FF FF 1F 00`, `F0 3F`, then the two references, the flag
    /// and two non-zero bytes (so the eight after `F0 3F` are not all zero).
    fn seg(cid: u32, a: u16, c: u16, flag: u16) -> Vec<u8> {
        let mut v = cid.to_le_bytes().to_vec();
        v.extend_from_slice(&[0xff, 0xff, 0x1f, 0x00, 0xf0, 0x3f]);
        v.extend_from_slice(&a.to_le_bytes());
        v.extend_from_slice(&c.to_le_bytes());
        v.extend_from_slice(&flag.to_le_bytes());
        v.extend_from_slice(&[0x01, 0x00]);
        v
    }

    /// One pre-2015 point record in the layout `entities` reads, carrying a point id; `entities`
    /// returns these in buffer order, which is the position numbering the segment records use.
    fn point(pid: u32) -> Vec<u8> {
        let mut v = pid.to_le_bytes().to_vec();
        v.extend_from_slice(&[0xff, 0xff, 0x1f, 0x00, 0x01]);
        v.extend_from_slice(&[0xff; 8]);
        v.extend_from_slice(&[0x00, 0x00, 0x80, 0xbf]);
        v.extend_from_slice(&[0u8; 16]);
        v.extend_from_slice(&[0x80, 0xbf, 0x00, 0x00]);
        v.extend_from_slice(&[0xf0, 0x3f, 0x1e, 0x00]);
        v.extend_from_slice(&2.0f64.to_le_bytes());
        v.extend_from_slice(&3.0f64.to_le_bytes());
        v
    }

    #[test]
    fn closed_profile_preserves_only_explicit_construction_handles() {
        fn point_at(id: u32, x: f64, y: f64) -> Vec<u8> {
            let mut p = point(id);
            let n = p.len();
            p[n - 16..n - 8].copy_from_slice(&x.to_le_bytes());
            p[n - 8..].copy_from_slice(&y.to_le_bytes());
            p
        }
        fn segment(cid: u32, a: u16, c: u16, flag: u16) -> Vec<u8> {
            let mut p = point(cid);
            p.truncate(p.len() - 18);
            p.extend(a.to_le_bytes());
            p.extend(c.to_le_bytes());
            p.extend(flag.to_le_bytes());
            p.extend([0; 26]);
            p
        }
        for flag in [0, 1] {
            let coords = [(1, 0.0, 0.0), (2, 1.0, 0.0), (3, 1.0, 1.0),
                          (4, 0.0, 1.0), (5, 2.0, 0.0), (6, 3.0, 0.0)];
            let mut b = Vec::new();
            let mut sk = Sketch::new("S", 0);
            for (id, x, y) in coords {
                b.extend(point_at(id, x, y));
                sk.points.insert(id, (x, y));
            }
            for (cid, a, c) in [(1, 0, 1), (2, 1, 2), (3, 2, 3), (4, 3, 0)] {
                b.extend(segment(cid, a, c, 1));
            }
            b.extend(segment(5, 4, 5, flag));
            sk.lines = vec![(1, 2), (2, 3), (3, 4), (5, 6)];
            for i in 0..4 { sk.curve_of.insert(("line".into(), i), format!("l{}", i + 1)); }
            recover_closed_record_profile(&b, &mut sk, 0, b.len());
            assert_eq!(!sk.srec_of.is_empty(), flag == 0);
            if flag == 0 {
                assert_eq!(sk.lines.last(), Some(&(5, 6)));
                assert!(sk.construction.contains(&4));
                assert_eq!(sk.curve_of.get(&("line".into(), 3)).map(String::as_str), Some("l5"));
            }
        }
    }

    #[test]
    fn closed_profile_accepts_coincident_arc_centers_with_distinct_ids() {
        fn point_at(id: u32, x: f64, y: f64) -> Vec<u8> {
            let mut p = point(id);
            let n = p.len();
            p[n - 16..n - 8].copy_from_slice(&x.to_le_bytes());
            p[n - 8..].copy_from_slice(&y.to_le_bytes());
            p
        }
        fn segment(cid: u32, a: u16, c: u16, center: Option<u16>) -> Vec<u8> {
            let mut p = point_at(cid, 0.0, 0.0);
            p.truncate(p.len() - 18);
            let k = p.len();
            p.extend_from_slice(&a.to_le_bytes());
            p.extend_from_slice(&c.to_le_bytes());
            p.extend_from_slice(&1u16.to_le_bytes());
            p.extend_from_slice(&[0; 26]);
            if let Some(center) = center {
                p[k + 20..k + 22].copy_from_slice(&center.to_le_bytes());
                p[k + 22..k + 24].copy_from_slice(&0xFFFEu16.to_le_bytes());
            }
            p
        }
        for delta in [0.0, 0.0001] {
            let coords = [(11u32, 0.0, 0.0), (9, 1.0, 0.5), (10, -1.0, 0.5),
                (12, -1.0, -0.5), (13, 1.0, -0.5), (3, delta, 0.0)];
            let mut b = Vec::new();
            let mut sk = Sketch::new("S", 0);
            for (id, x, y) in coords {
                b.extend(point_at(id, x, y));
                sk.points.insert(id, (x, y));
            }
            for p in [segment(1, 2, 3, None), segment(2, 1, 4, None),
                      segment(2, 1, 2, Some(0)), segment(3, 3, 4, Some(0))] {
                b.extend(p);
            }
            sk.arcs = vec![(9, 10, 11), (12, 13, 3)];
            sk.curve_of.insert(("arc".into(), 2), "a1".into());
            sk.curve_of.insert(("arc".into(), 3), "a2".into());
            recover_closed_record_profile(&b, &mut sk, 0, b.len());
            if delta == 0.0 {
                assert_eq!(sk.lines, [(10, 12), (9, 13)]);
                assert_eq!(sk.arcs, [(9, 10, 11), (12, 13, 11)]);
                assert_eq!(sk.srec_of.get(&("arc".into(), 3)).map(String::as_str), Some("a2"));
            } else {
                assert!(sk.lines.is_empty());
                assert_eq!(sk.arcs, [(9, 10, 11), (12, 13, 3)]);
                assert!(sk.srec_of.is_empty());
            }
        }
    }
    fn triangle() -> Sketch {
        let mut sk = Sketch::new("Sketch1", 0);
        for (id, xy) in [(10u32, (0.0, 0.0)), (20, (10.0, 0.0)), (30, (5.0, 8.0)), (40, (5.0, 0.0)), (50, (5.0, 8.0))] {
            sk.points.insert(id, xy);
        }
        sk.lines = vec![(10, 20), (20, 30), (30, 10)];
        sk
    }

    #[test]
    fn entities_reads_point_ids_in_buffer_order() {
        let mut b = Vec::new();
        for id in [10u32, 20, 30] {
            b.extend(point(id));
        }
        let ids: Vec<u32> = entities(&b, 0, b.len()).into_iter().filter_map(|x| if let Ent::P(id, ..) = x { Some(id) } else { None }).collect();
        assert_eq!(ids, vec![10, 20, 30]);
    }

    #[test]
    fn a_curve_on_a_model_edge_is_read_at_its_place_among_the_curves() {
        // the newer layout: 8 zero bytes before the body, and a reference to the edge before both
        let record = |id: u32, refers: bool, body: &[u8]| {
            let mut r = id.to_le_bytes().to_vec();
            r.extend([0xff, 0xff, 0x1f, 0, 3]);
            r.extend([0xff; 8]);
            r.extend([0, 0, 0x80, 0xbf]);
            r.extend([0; 16]);
            r.extend([0x80, 0xbf]);
            if refers { r.extend([0xca, 0x80]); r.extend([7; 60]); } else { r.extend([0; 20]); }
            r.extend([0xf0, 0x3f]);
            r.extend([0; 8]);
            r.extend(body);
            r
        };
        let curve = |a: u16, c: u16, flag: u16, minus: f64| {
            let mut r: Vec<u8> = [a, c, flag, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
            r.extend(minus.to_le_bytes());
            r.extend([0; 40]);
            r
        };
        let points: IndexMap<u32, (f64, f64)> = [(10, (0.0, 0.0)), (20, (1.0, 0.0)), (30, (0.0, 1.0))].into_iter().collect();
        let raw = [Some(10), Some(20), Some(30)];
        let plain = Some((10, 20, false, false));
        for (flag, minus, want) in [(0, -1.0, vec![Some((30, 10, true, true)), plain]), (1, -1.0, vec![plain]), (0, 1.0, vec![plain])] {
            let mut b = Vec::new();
            for (id, (x, y)) in &points {
                let mut body = vec![0x1e, 0];
                body.extend(x.to_le_bytes());
                body.extend(y.to_le_bytes());
                body.extend([0; 20]);
                b.extend(record(*id, false, &body));
            }
            b.extend(record(9, true, &curve(2, 0, flag, minus)));
            b.extend(record(1, false, &curve(0, 1, 1, -1.0)));
            assert_eq!(record_lines(&entities_on(&b, 0, b.len(), true, None), &raw, &points), want);
            // a line whose header holds a small number among the FF counts too, asked for only
            let mut odd = record(2, false, &curve(1, 2, 0, -1.0));
            odd[13..15].copy_from_slice(&[4, 0]);
            let with: Vec<u8> = [&b[..], &odd].concat();
            let more: Vec<_> = want.iter().copied().chain([Some((20, 30, false, true))]).collect();
            assert_eq!(record_lines(&entities_on(&with, 0, with.len(), true, None), &raw, &points), more);
            assert_eq!(entities(&with, 0, with.len()).len(), entities(&b, 0, b.len()).len());
            // not asked for, it is the unlocated point it always was
            let located: Vec<bool> = entities(&b, 0, b.len()).iter().filter_map(|x| if let Ent::P(_, _, _, at) = x { Some(*at) } else { None }).collect();
            assert_eq!(located, [true, true, true, false]);
        }
    }

    #[test]
    fn circles_are_numbered_among_themselves_and_one_on_a_model_edge_is_among_them() {
        // the older layout: no zero bytes between `F0 3F` and the body
        let record = |id: u32, refers: bool, body: &[u8]| {
            let mut r = id.to_le_bytes().to_vec();
            r.extend([0xff, 0xff, 0x1f, 0, 3]);
            r.extend([0xff; 8]);
            r.extend([0, 0, 0x80, 0xbf]);
            r.extend([0; 16]);
            r.extend([0x80, 0xbf]);
            if refers { r.extend([0xca, 0x80]); r.extend([7; 60]); } else { r.extend([0; 20]); }
            r.extend([0xf0, 0x3f]);
            r.extend(body);
            r
        };
        let curve = |a: u16, c: u16, centre: Option<u16>, flag: u16| {
            let mut r: Vec<u8> = [a, c, flag, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
            r.extend((-1.0f64).to_le_bytes());
            r.extend([0; 4]);
            r.extend([centre.unwrap_or(0xFFFE), if centre.is_some() { 0xFFFE } else { 0xFFFF }].iter().flat_map(|v| v.to_le_bytes()));
            r.extend([0; 16]);
            r
        };
        let points: IndexMap<u32, (f64, f64)> = [(10, (0.0, 0.0)), (20, (0.1, 0.0)), (30, (0.06, 0.0)), (40, (0.0, 0.05))].into_iter().collect();
        let mut b = Vec::new();
        for (id, (x, y)) in &points {
            let mut body = vec![0x1e, 0];
            body.extend(x.to_le_bytes());
            body.extend(y.to_le_bytes());
            body.extend([0; 20]);
            b.extend(record(*id, false, &body));
        }
        for (id, refers, body) in [(1, false, curve(1, 2, None, 1)), (2, false, curve(2, 2, Some(0), 1)),
                                   (3, false, curve(1, 3, Some(0), 1)), (9, true, curve(3, 3, Some(0), 0))] {
            b.extend(record(id, refers, &body));
        }
        let raw = [Some(10), Some(20), Some(30), Some(40)];
        let ents = entities_on(&b, 0, b.len(), true, None);
        assert_eq!(record_circles(&ents, &raw, &points), [Some((10, 30, false)), None, Some((10, 40, true))]); // the second no arc
        assert_eq!(record_lines(&ents, &raw, &points), [Some((20, 30, false, false)), None, None, None]);
        let located: Vec<bool> = entities(&b, 0, b.len()).iter().filter_map(|x| if let Ent::P(_, _, _, at) = x { Some(*at) } else { None }).collect();
        assert_eq!(located, [true, true, true, true, false]);
    }

    #[test]
    fn two_circles_with_one_centre_are_as_far_apart_as_their_edges() {
        let state = |name: &str, value: f64, handles: [(u16, u16); 2]| {
            let mut out = vec![0x99, 0x87, 0, 0, 0, 0, 0x88, 0x88, 4, 0x80];
            out.extend(parameter(name, value));
            for (tag, id) in handles {
                out.extend(tag.to_le_bytes());
                out.extend(id.to_le_bytes());
                out.extend([0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
            }
            out
        };
        let read = |raw: &[u8]| {
            let mut sk = Sketch::new("S", 0);
            sk.points.extend([(1, (0.02, 0.01)), (2, (0.06, 0.01)), (3, (0.02, 0.01)), (4, (0.02, 0.06)), (5, (0.12, 0.01)), (6, (0.15, 0.01))]);
            sk.raw_point_ids = vec![Some(1), Some(2), None, Some(3), Some(4), Some(5), Some(6)];
            sk.record_circles = vec![Some((1, 2, false)), Some((5, 6, false)), Some((3, 4, true))];
            let tags: Tags = [(0x8030, "sgArcHandle".to_string())].into();
            current_dimensions(raw, &tags, &mut sk, 0, raw.len());
            sk.measured.iter().map(|d| (d.name.clone(), d.cls.clone(), d.handles.iter().map(|h| (h.cls.clone(), h.id)).collect::<Vec<_>>())).collect::<Vec<_>>()
        };
        let c = 0x8030;
        let want = |name: &str, cls: &str, a: u32, b: u32| (name.to_string(), "sgPntPntDist".to_string(), vec![(cls.to_string(), a), (cls.to_string(), b)]);
        assert_eq!(read(&[state("D1", 0.01, [(c, 0), (c, 2)]), state("D2", 0.1, [(c, 1), (c, 2)]), state("D3", 0.1, [(c, 1), (0x8010, 0)])].concat()),
                   [want("D1", "sgArcHandle", 0, 2), want("D2", "sgPointHandle", 5, 3), want("D3", "sgPointHandle", 5, 0)]);
        assert_eq!(read(&state("D1", 0.02, [(c, 0), (c, 2)])), []);
    }

    #[test]
    fn construction_circles_and_arcs_only_their_records_hold() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.0)), (3, (0.03, 0.0)), (4, (0.04, 0.0)), (5, (0.0, 0.03))]);
        sk.raw_point_ids = (1..=5).map(Some).collect();
        sk.lines = vec![(1, 3)];
        sk.curve_of.insert(("line".into(), 0), "l1".into());
        let (straight, round) = ([0, 0xFFFF, 0, 0, 0, 0], [0, 0xFFFE, 0, 0, 0, 0]);
        let ents = [Ent::S(1, 0, 2, 1, straight), Ent::S(2, 1, 1, 0, round), Ent::S(3, 2, 4, 0, round), Ent::S(4, 3, 3, 1, round)];
        for _ in 0..2 {
            construction_rounds(&mut sk, &ents);
            // one that isn't construction is left to the readers of the profile
            assert_eq!((&sk.circles, &sk.arcs), (&vec![(1, 0.01)], &vec![(3, 5, 1)]));
            assert!(sk.construction_circles.contains(&0) && sk.construction_arcs.contains(&0));
            let numbers: Vec<_> = sk.curve_of.iter().map(|((_, h), c)| (*h, c.as_str())).collect();
            assert_eq!(numbers, [(0, "l1"), (1, "c1"), (2, "a1")]);
        }
    }

    #[test]
    fn the_state_in_force_is_the_one_whose_value_is_shown() {
        const P: u16 = 0x8010;
        const L: u16 = 0x8020;
        let state = |name: &str, v: f64, handles: [(u16, u16); 2]| {
            let mut out = vec![0; 10];
            out.extend(parameter(name, v));
            for (tag, id) in handles {
                out.extend(tag.to_le_bytes());
                out.extend(id.to_le_bytes());
                out.extend([0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
            }
            out
        };
        let right = std::f64::consts::FRAC_PI_2;
        let raw = [state("D1", 0.1, [(P, 0), (P, 1)]), state("D1", 0.04, [(L, 0), (L, 1)]), state("D1", 0.07, [(L, 0), (L, 1)]),
                   state("D2", right, [(L, 0), (L, 2)]), state("D3", 0.1, [(P, 0), (P, 1)])].concat();
        let shown = |texts: &[(&str, &str)], unit: Option<f64>| {
            let mut sk = Sketch::new("S", 0);
            sk.points.extend([(10, (0.0, 0.0)), (20, (0.1, 0.0)), (30, (0.1, 0.04)), (40, (0.0, 0.04))]);
            sk.raw_point_ids = vec![Some(10), Some(20), Some(30), Some(40)];
            sk.record_lines = vec![Some((10, 20, false, false)), Some((30, 40, false, false)), Some((20, 30, false, false))];
            let lines = vec![Handle { cls: "sgLineHandle".into(), id: 0 }, Handle { cls: "sgLineHandle".into(), id: 2 }];
            for (name, value) in [("D1", 0.07), ("D2", right)] {
                sk.dims.push(Dim { name: name.into(), cls: "sgLLDist".into(), value, handles: lines.clone() });
            }
            sk.shown = texts.iter().map(|(n, t)| (n.to_string(), t.to_string())).collect();
            sk.shown_unit = unit;
            let tags: Tags = [(L as u32, "sgLineHandle".to_string())].into();
            shown_dimensions(&raw, &tags, &mut sk, 0, raw.len());
            sk.dims.iter().map(|d| (d.name.clone(), d.cls.clone(), d.value, d.handles.iter().map(|h| h.id).collect::<Vec<_>>())).collect::<Vec<_>>()
        };
        let row = |name: &str, cls: &str, v: f64, a: u32, b: u32| (name.to_string(), cls.to_string(), v, vec![a, b]);
        let wrong = [row("D1", "sgLLDist", 0.07, 0, 2), row("D2", "sgLLDist", right, 0, 2)];
        assert_eq!(shown(&[("D1", "40"), ("D2", "90°"), ("D3", "2x 100,0")], Some(1.0)),
                   [row("D1", "sgLLDist", 0.04, 0, 1), row("D2", "sgAnglDim", right, 0, 2), row("D3", "sgPntPntDist", 0.1, 0, 1)]);
        // no record has the value shown, or the unit isn't known: as before
        assert_eq!(shown(&[("D1", "41"), ("D3", "<MOD-DIAM>7")], Some(1.0)), wrong);
        assert_eq!(shown(&[("D1", "40")], None), wrong);

        let raw = [state("D1", 0.0508, [(P, 0), (P, 1)]), state("D2", 0.00635, [(P, 0), (P, 1)])].concat();
        let unit = |a: &str, b: &str| shown_unit(&raw, &[(0, raw.len(), &[("D1".to_string(), a.to_string()), ("D2".to_string(), b.to_string())][..])],
                                                 &[1.0, 25.4, 10.0, 1000.0, 304.8]);
        assert_eq!((unit("2", ".25"), unit("50.8", "6.35"), unit("3", "90°")), (Some(25.4), Some(1.0), None));
    }

    #[test]
    fn a_distance_that_fits_both_axes_runs_along_the_one_its_class_names() {
        const V: u16 = 0x8055;
        let state = |name: &str, head: &[u8], v: f64, ids: [u16; 2]| {
            let mut out = head.to_vec();
            out.extend([0; 8]);
            out.extend(parameter(name, v));
            for id in ids {
                out.extend(0x8010u16.to_le_bytes());
                out.extend(id.to_le_bytes());
                out.extend([0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
            }
            out
        };
        let read = |raw: &[u8]| {
            let mut sk = Sketch::new("S", 0);
            sk.end = raw.len();
            sk.points.extend([(1, (0.0, 0.0)), (2, (0.03, 0.03)), (3, (0.05, 0.02))]);
            sk.raw_point_ids = vec![Some(1), Some(2), Some(3)];
            current_dimensions(raw, &Tags::new(), &mut sk, 0, raw.len());
            settle_axes(raw, vec![&mut sk]);
            assert_eq!(sk.dims.iter().map(|d| &d.cls).collect::<Vec<_>>(), sk.measured.iter().map(|d| &d.cls).collect::<Vec<_>>());
            sk.dims.iter().map(|d| d.cls.replace("sgPntPnt", "")).collect::<Vec<_>>()
        };
        let pad = |tag: u16| [vec![0; 20], tag.to_le_bytes().to_vec()].concat();
        let both = state("D1", &pad(V), 0.03, [0, 1]);
        // its class number is that of a vertical distance elsewhere
        assert_eq!(read(&[both.clone(), state("D2", &pad(V), 0.02, [0, 2])].concat()), ["VertDist", "VertDist"]);
        // nothing tells, or another number does: as before
        assert_eq!(read(&both), ["HorDist"]);
        assert_eq!(read(&[both, state("D2", &pad(V + 1), 0.02, [0, 2])].concat()), ["HorDist", "VertDist"]);
        // a number of copies is no size, though its bytes read as one are nearly 0, as these points measure
        let copies = f64::from_le_bytes([3, 0, 0, 0, 0, 0, 0, 0x1a]);
        let count = |known: bool| {
            let raw = [state("D1", &pad(V), 0.02, [0, 2]), state("D2", &pad(V), copies, [0, 3])].concat();
            let mut sk = Sketch::new("S", 0);
            sk.points.extend([(1, (0.0, 0.0)), (3, (0.05, 0.02)), (4, (0.05, 0.0))]);
            sk.raw_point_ids = vec![Some(1), None, Some(3), Some(4)];
            if known { sk.counts = whole_numbers(&raw, 0, raw.len()); }
            current_dimensions(&raw, &Tags::new(), &mut sk, 0, raw.len());
            (sk.counts.get("D2").copied(), sk.dims.len())
        };
        assert_eq!((count(false), count(true)), ((None, 2), (Some(3), 1)));
        // the first of a class declares its name
        assert_eq!(read(&state("D1", b"\0\0\0\0\0\0\0\0sgPntPntVertDist", 0.03, [0, 1])), ["VertDist"]);
    }

    #[test]
    fn a_parameter_that_holds_a_whole_number() {
        let number = |name: &str, n: u32, text: bool| {
            let mut out = parameter(name, 0.0);
            out.truncate(out.len() - 14);
            if text { out.extend([0xff, 0xfe, 0xff, 0]); }
            out.extend([0, 0]);
            out.extend(n.to_le_bytes());
            out.extend([0, 0, 0, 0x35]);
            out.extend([0; 8]);
            out
        };
        let raw = [number("D1", 6, true), number("D2", 24, false), number("D1", 7, true), parameter("D3", 0.25), number("D4", 1, true),
                   number("D5", 501, true)].concat();
        assert_eq!(whole_numbers(&raw, 0, raw.len()), IndexMap::from([("D2".to_string(), 24), ("D1".to_string(), 7)]));
    }

    #[test]
    fn old_file_positions_decode_to_ids_and_add_centrelines() {
        let mut b = Vec::new();
        for id in [10u32, 20, 30, 40, 50] {
            b.extend(point(id));
        }
        for r in [seg(1, 0, 1, 1), seg(2, 1, 2, 1), seg(3, 2, 0, 1), seg(4, 0, 1, 0), seg(5, 3, 4, 0)] {
            b.extend(r);
        }
        let mut sk = triangle();
        read_segments(&b, &mut sk, 0, b.len(), &IndexMap::new(), true);
        assert!(sk.lines.contains(&(40, 50)), "centreline 40->50 should be read");
        let mut cons: Vec<(u32, u32)> = sk.construction.iter().map(|&n| sk.lines[n]).collect();
        cons.sort();
        assert_eq!(cons, vec![(10, 20), (40, 50)]);
    }

    #[test]
    fn old_file_misread_numbering_reads_nothing() {
        let mut b = Vec::new();
        for id in [10u32, 20, 30, 40, 50] {
            b.extend(point(id));
        }
        for r in [seg(1, 0, 3, 1), seg(2, 3, 4, 0)] {
            b.extend(r);
        }
        let mut sk = triangle();
        read_segments(&b, &mut sk, 0, b.len(), &IndexMap::new(), true);
        assert_eq!(sk.lines, vec![(10, 20), (20, 30), (30, 10)]);
        assert!(sk.construction.is_empty());
    }

    #[test]
    fn new_file_still_uses_id_minus_one() {
        let mut sk = Sketch::new("Sketch1", 0);
        for (id, xy) in [(1u32, (0.0, 0.0)), (2, (10.0, 0.0)), (3, (5.0, 8.0)), (4, (5.0, 0.0))] {
            sk.points.insert(id, xy);
        }
        sk.lines = vec![(1, 2), (2, 3), (3, 1)];
        let mut b = Vec::new();
        for r in [seg(1, 0, 1, 1), seg(2, 1, 2, 1), seg(3, 0, 3, 0)] {
            b.extend(r);
        }
        read_segments(&b, &mut sk, 0, b.len(), &IndexMap::new(), false);
        assert!(sk.lines.contains(&(1, 4)), "centreline ids 1,4 (id-1 scheme) should be read");
        let n = sk.lines.iter().position(|l| *l == (1, 4)).unwrap();
        assert!(sk.construction.contains(&n));
    }
}

#[cfg(test)]
mod attachment_tests {
    // F-038: dimension attachment records carry projected model edges (see the Python tests).
    use super::*;

    fn attachment(value: f64, p1: (f64, f64), p2: (f64, f64)) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(p1.0.to_le_bytes());
        b.extend(p1.1.to_le_bytes());
        b.extend([0u8; 8]);
        b.extend(p2.0.to_le_bytes());
        b.extend(p2.1.to_le_bytes());
        b.extend([0u8; 8 + 64]);
        b.extend(value.to_le_bytes());
        b.extend([0u8; 16]);
        b.extend(value.to_le_bytes());
        b
    }

    fn sketch() -> Sketch {
        let mut sk = Sketch::new("Sketch1", 0);
        sk.points.insert(1, (0.0, 0.0));
        sk.points.insert(2, (0.05, 0.0));
        sk.lines = vec![(1, 2)];
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgLLDist".into(), value: 0.01,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 0 }, Handle { cls: "sgLineHandle".into(), id: 7 }] }];
        sk.curve_of.insert(("line".to_string(), 0), "l1".to_string());
        sk
    }

    fn point_line_sketch() -> Sketch {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (-0.04, 0.07)), (2, (0.05, 0.08)), (3, (0.0, 0.02))]);
        sk.point_order = vec![1, 2, 3];
        sk.raw_point_ids = vec![None, None, Some(3)];
        sk.dims = vec![Dim { name: "D1".into(), cls: "sgPntLineDist".into(), value: 0.01,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 2 }, Handle { cls: "sgLineHandle".into(), id: 7 }] }];
        sk
    }

    #[test]
    fn point_line_attachment_links_unique_projected_edge() {
        let mut sk = point_line_sketch();
        let b = attachment(0.01, (-0.02, 0.01), (0.03, 0.01));
        recover_attachment_lines(&b, &mut sk, 0, b.len());
        assert_eq!(sk.curve_of[&("line".into(), 7)], "l1");
        assert!(sk.construction.contains(&0));
        let (a, c) = sk.lines[0];
        assert_eq!((sk.points[&a], sk.points[&c]), ((-0.02, 0.01), (0.03, 0.01)));
    }

    #[test]
    fn point_line_attachment_rejects_ambiguous_or_missing_records() {
        let b = attachment(0.01, (-0.02, 0.01), (0.03, 0.01));
        for case in ["point", "line", "raw", "resolved", "record", "distance"] {
            let mut sk = point_line_sketch();
            let mut data = b.clone();
            match case {
                "point" => { sk.points.insert(2, (0.05, 0.0)); }
                "line" => data.extend(attachment(0.01, (-0.04, 0.03), (0.05, 0.03))),
                "raw" => sk.raw_point_ids[2] = None,
                "resolved" => { sk.curve_of.insert(("line".into(), 7), "l9".into()); }
                "record" => { sk.srec_geom.insert(("line".into(), 7), (1, 2, None)); }
                "distance" => { sk.points.insert(3, (0.0, 0.04)); }
                _ => unreachable!(),
            }
            recover_attachment_lines(&data, &mut sk, 0, data.len());
            assert!(sk.lines.is_empty(), "{case}");
            assert_eq!(sk.curve_of.get(&("line".into(), 7)).map(String::as_str), if case == "resolved" { Some("l9") } else { None }, "{case}");
        }
    }

    #[test]
    fn stored_line_extracted() {
        let b = attachment(0.01, (-0.02, 0.01), (0.03, 0.01));
        let lines = attachment_lines(&b, 0, b.len(), 0.01);
        assert!(lines.contains(&((-0.02, 0.01), (0.03, 0.01))));
    }

    #[test]
    fn value_once_is_not_an_attachment() {
        let mut b = Vec::new();
        b.extend((-0.02f64).to_le_bytes());
        b.extend((0.03f64).to_le_bytes());
        b.extend([0u8; 8]);
        b.extend((0.04f64).to_le_bytes());
        b.extend((0.03f64).to_le_bytes());
        b.extend([0u8; 8 + 64]);
        b.extend(0.01f64.to_le_bytes());
        assert!(attachment_lines(&b, 0, b.len(), 0.01).is_empty());
    }

    #[test]
    fn unique_parallel_stored_line_links_the_handle() {
        let mut sk = sketch();
        let b = attachment(0.01, (-0.02, 0.01), (0.03, 0.01));
        recover_attachment_lines(&b, &mut sk, 0, b.len());
        assert_eq!(sk.lines.last(), Some(&(3, 4)));
        assert!(sk.construction.contains(&(sk.lines.len() - 1)));
        assert_eq!(sk.curve_of[&("line".to_string(), 7)], format!("l{}", sk.lines.len()));
        assert_eq!(sk.points[&3], (-0.02, 0.01));
        assert_eq!(sk.points[&4], (0.03, 0.01));
    }

    #[test]
    fn wrong_distance_links_nothing() {
        let mut sk = sketch();
        let b = attachment(0.01, (-0.02, 0.02), (0.03, 0.02));
        recover_attachment_lines(&b, &mut sk, 0, b.len());
        assert_eq!(sk.lines, [(1, 2)]);
        assert!(!sk.curve_of.contains_key(&("line".to_string(), 7)));
    }

    #[test]
    fn two_fitting_lines_are_ambiguous_and_link_nothing() {
        let mut sk = sketch();
        let mut b = attachment(0.01, (-0.02, 0.01), (0.03, 0.01));
        b.extend(attachment(0.01, (-0.04, -0.01), (0.05, -0.01)));
        recover_attachment_lines(&b, &mut sk, 0, b.len());
        assert_eq!(sk.lines, [(1, 2)]);
        assert!(!sk.curve_of.contains_key(&("line".to_string(), 7)));
    }

    #[test]
    fn non_parallel_stored_line_links_nothing() {
        let mut sk = sketch();
        let b = attachment(0.01, (0.0, -0.01), (0.0, 0.03));
        recover_attachment_lines(&b, &mut sk, 0, b.len());
        assert_eq!(sk.lines, [(1, 2)]);
    }
}

#[cfg(test)]
mod centre_tests {
    use super::*;

    fn pt(id: u32) -> Handle {
        Handle { cls: "point".into(), id: id - 1 }
    }

    #[test]
    fn a_circle_takes_the_point_the_file_counts_as_a_centre() {
        let mut sk = Sketch::new("s", 0);
        // a centreline 1-2, a circle about its end 2 through 4, read about 5 (numbered next)
        for (id, p, n) in [(1, (0.0, 7.0), 0), (2, (0.0, 0.0), 1), (4, (3.0, 4.0), 0), (5, (9.0, 4.0), 0), (6, (50.0, 4.0), 1)] {
            sk.points.insert(id, p);
            sk.centre_of.insert(id, n);
        }
        let curves: IndexMap<(String, u16), Vec<u32>> = [((ARC.to_string(), 0), vec![4])].into_iter().collect();
        sk.circles.push((5, 6.0));
        sk.curve_of.insert(("arc".into(), 0), "c1".into());
        counted_centres(&mut sk, &curves);
        assert_eq!(sk.circles, vec![(2, 5.0)]);
        // one whose centre is counted stays
        counted_centres(&mut sk, &curves);
        assert_eq!(sk.circles, vec![(2, 5.0)]);
    }

    #[test]
    fn circles_with_each_others_centres_at_the_dimensioned_radius() {
        let mut sk = Sketch::new("s", 0);
        // three holes of radius 5: centres 1, 2, 3, read through the points of the next one
        for (id, p) in [(1, (0.0, 0.0)), (2, (40.0, 0.0)), (3, (0.0, 90.0)), (11, (3.0, 4.0)), (12, (43.0, 4.0)), (13, (3.0, 94.0))] {
            sk.points.insert(id, p);
        }
        let far = |a: u32, b: u32| hypot(sk.points[&a], sk.points[&b]);
        let read = vec![(1, far(1, 12)), (2, far(2, 13)), (3, far(3, 11))];
        sk.circles = read.clone();
        let ids = [1, 2, 3, 11, 12, 13];
        exchanged_centres(&mut sk, &[7.0], &ids);
        assert_eq!(sk.circles, read);
        exchanged_centres(&mut sk, &[5.0], &ids);
        assert_eq!(sk.circles, vec![(2, 5.0), (3, 5.0), (1, 5.0)]);
    }

    #[test]
    fn a_point_left_at_the_origin_is_put_as_its_partners_mirror() {
        let mut sk = Sketch::new("s", 0);
        // a corner at (1, 0) mirrored about y = 2: (1, 4), written as (0, 0); another pair shows the line
        for (id, p) in [(2, (5.0, 0.0)), (3, (5.0, 4.0)), (4, (1.0, 0.0)), (5, (0.0, 1e-309))] {
            sk.points.insert(id, p);
        }
        let line = Handle { cls: "line".into(), id: 9 };
        sk.relations.push(Relation { kind: 11, groups: vec![vec![pt(2), pt(3), line.clone()]] });
        sk.relations.push(Relation { kind: 11, groups: vec![vec![pt(4), pt(5), line]] });
        symmetric_points(&mut sk);
        let p = sk.points[&5];
        assert!((p.0 - 1.0).abs() < 1e-12 && (p.1 - 4.0).abs() < 1e-12, "{p:?}");
        // the handles' class not read: only where two other pairs show the same axis
        let mut sk2 = sk.clone();
        sk2.points.insert(5, (0.0, 1e-309));
        sk2.relations.iter_mut().flat_map(|r| r.groups.iter_mut().flatten()).filter(|h| h.cls == "point").for_each(|h| h.cls = "?".into());
        symmetric_points(&mut sk2);
        assert_eq!(sk2.points[&5], (0.0, 1e-309));
        sk2.points.insert(6, (7.0, -1.0));
        sk2.points.insert(7, (7.0, 5.0));
        sk2.relations.push(Relation { kind: 11, groups: vec![vec![Handle { cls: "?".into(), id: 5 }, Handle { cls: "?".into(), id: 6 }, Handle { cls: "line".into(), id: 9 }]] });
        symmetric_points(&mut sk2);
        let p = sk2.points[&5];
        assert!((p.0 - 1.0).abs() < 1e-12 && (p.1 - 4.0).abs() < 1e-12, "{p:?}");
        // a point at the origin that is its partner's mirror stays
        sk.points.insert(4, (0.0, 4.0));
        sk.points.insert(5, (0.0, 0.0));
        symmetric_points(&mut sk);
        assert_eq!(sk.points[&5], (0.0, 0.0));
    }
}

#[cfg(test)]
mod missing_curve_tests {
    use super::*;

    /// A square's points 1 to 4 and a fifth in its middle.
    fn points() -> IndexMap<u32, (f64, f64)> {
        [(1, (0.0, 0.0)), (2, (1.0, 0.0)), (3, (1.0, 1.0)), (4, (0.0, 1.0)), (5, (0.5, 0.5))].into_iter().collect()
    }
    const SQUARE: [(u32, u32); 4] = [(1, 2), (2, 3), (3, 4), (4, 1)];

    #[test]
    fn records_add_what_a_one_ended_line_lacks() {
        let mut sk = Sketch::new("profile", 0);
        sk.points = points().into_iter().take(3).collect();
        sk.lines = vec![(2, 3), (1, 2)];
        sk.curve_of = [(("line".to_string(), 7), "l1".to_string()), (("line".to_string(), 8), "l2".to_string())].into_iter().collect();
        let partial: IndexMap<u16, Vec<u32>> = [(5, vec![3]), (6, vec![1])].into_iter().collect();
        assert!(holds_the_reading(&sk, &SQUARE, &[], &[], 2));
        assert!(add_missing(&mut sk, &points(), &SQUARE, &[], &[], &[3].into(), &partial));
        // the curves read keep their numbers, and each end's line takes that end's
        assert_eq!(sk.lines, [(2, 3), (1, 2), (3, 4), (4, 1)]);
        assert_eq!(sk.construction, [3].into());
        let of = |n: u16| sk.curve_of[&("line".to_string(), n)].as_str();
        assert_eq!([of(7), of(8), of(5), of(6)], ["l1", "l2", "l3", "l4"]);
        assert_eq!(sk.points[&4], (0.0, 1.0));
    }

    #[test]
    fn records_that_lack_a_curve_read_are_not_taken() {
        let mut sk = Sketch::new("profile", 0);
        sk.points = points();
        sk.lines = vec![(1, 3)];
        assert!(!holds_the_reading(&sk, &SQUARE, &[], &[], 1));
        sk.lines = vec![(1, 2), (2, 3), (3, 4)];
        assert!(holds_the_reading(&sk, &SQUARE, &[], &[], 1));
        assert!(!holds_the_reading(&sk, &SQUARE, &[], &[], 2));
    }

    #[test]
    fn a_record_puts_a_circle_round_its_centre() {
        let mut sk = Sketch::new("profile", 0);
        sk.points = points();
        sk.circles = vec![(2, 1.0)];
        let none = IndexMap::new();
        // an arc there: nothing is added
        assert!(!add_missing(&mut sk, &points(), &[(1, 2)], &[(2, 3, 5)], &[], &Default::default(), &none));
        assert!(sk.lines.is_empty() && sk.circles == [(2, 1.0)]);
        let r = 0.5f64.sqrt();
        assert!(add_missing(&mut sk, &points(), &[(1, 2)], &[], &[(5, r)], &Default::default(), &none));
        assert_eq!((sk.circles, sk.lines), (vec![(5, r)], vec![(1, 2)]));
    }
}

#[cfg(test)]
mod placed_point_tests {
    use super::*;

    #[test]
    fn only_free_points_of_the_sketch_itself_are_placed() {
        let mut b = Vec::new();
        for (pid, x, kind, state) in [(1u32, 0.01f64, 1u16, 4u8), (2, 0.03, 1, 5), (3, 0.05, 8, 4), (4, 0.07, 1, 4)] {
            let mut head = vec![0xff, 0xff, 0x1f, 0, 1];
            head.extend([0xff; 8]);
            head.extend([0; 41]);
            head[37] = state;
            b.extend(pid.to_le_bytes());
            b.extend(head);
            b.extend([0xf0, 0x3f]);
            b.extend([0; 8]);
            b.extend([0x1e, 0]);
            b.extend(x.to_le_bytes());
            b.extend(0.02f64.to_le_bytes());
            b.extend(kind.to_le_bytes());
            b.extend([0; 50]);
        }
        let mut sk = Sketch::new("placement", 0);
        read_sketch_once(&b, &Tags::new(), &mut sk, 0, b.len(), None, &Tags::new(), false);
        assert_eq!(sk.points.len(), 4);
        assert_eq!(sk.placed_points, vec![1, 4]);
    }

    #[test]
    fn a_point_with_another_mark_keeps_its_place_in_the_list() {
        let record = |id: u32, body: &[u8]| {
            let mut v = id.to_le_bytes().to_vec();
            v.extend([0xff, 0xff, 0x1f, 0, 3]);
            v.extend([0xff; 8]);
            v.extend([0, 0, 0x80, 0xbf]);
            v.extend([0; 16]);
            v.extend([0x80, 0xbf]);
            v.extend([0; 22]);
            v.extend([0xf0, 0x3f]);
            v.extend([0; 8]);
            v.extend(body);
            v.extend([0; 48]);
            v
        };
        let marks = [0x1eu16, 0x12, 0x0e, 0x1a, 0x16, 0x0a];
        let mut b: Vec<u8> = marks.iter().zip(1u32..).flat_map(|(mark, id)| {
            record(id, &[&mark.to_le_bytes()[..], &(0.01 * (id - 1) as f64).to_le_bytes(), &0.02f64.to_le_bytes()].concat())
        }).collect();
        // curves from the 19th and the 15th point stay curves; so does an end that no point mark is
        for (id, a, way) in [(1u32, 0x12u16, 1.0f64), (2, 0x0e, -1.0), (3, 0x11, 1.0)] {
            b.extend(record(id, &[&a.to_le_bytes()[..], &[3, 0, 1, 0, 0, 0], &way.to_le_bytes()].concat()));
        }
        let ents = entities(&b, 0, b.len());
        let points: Vec<_> = ents.iter().filter_map(|x| match x { Ent::P(id, x, y, at) => Some((*id, *x, *y, *at)), _ => None }).collect();
        assert_eq!(points, (0..6).map(|n| (n + 1, 0.01 * n as f64, 0.02, true)).collect::<Vec<_>>());
        let ends: Vec<_> = ents.iter().filter_map(|x| match x { Ent::S(_, a, c, ..) => Some((*a, *c)), _ => None }).collect();
        assert_eq!(ends, vec![(0x12, 3), (0x0e, 3), (0x11, 3)]);
    }

    #[test]
    fn a_curve_from_the_31st_point_is_no_second_record_of_the_point_with_its_number() {
        let record = |id: u32, body: &[u8]| {
            let mut v = id.to_le_bytes().to_vec();
            v.extend([0xff, 0xff, 0x1f, 0, 1]);
            v.extend([0xff; 8]);
            v.extend([0, 0, 0x80, 0xbf]);
            v.extend([0; 16]);
            v.extend([0x80, 0xbf]);
            v.extend([0; 22]);
            v.extend([0xf0, 0x3f]);
            v.extend([0; 8]);
            v.extend(body);
            v.extend([0; 48]);
            v
        };
        let point = |x: f64, y: f64| [&[0x1e, 0][..], &x.to_le_bytes(), &y.to_le_bytes()].concat();
        let curve = |a: u16, c: u16, flag: u16, way: f64| [&a.to_le_bytes()[..], &c.to_le_bytes(), &flag.to_le_bytes(), &[0, 0], &way.to_le_bytes()].concat();
        // points whose y or x is 1 or 0 stay points
        let mut b: Vec<u8> = [(-0.0254, 0.0225), (1.0, 1.0), (0.0, 1.0), (0.0, 0.0)].iter().zip(16..).flat_map(|(&(x, y), id)| record(id, &point(x, y))).collect();
        for (id, flag, way) in [(16, 1, -1.0), (17, 0, 1.0)] {
            b.extend(record(id, &curve(30, 6, flag, way)));
        }
        let mut sk = Sketch::new("Sketch1", 0);
        read_sketch_once(&b, &Tags::new(), &mut sk, 0, b.len(), None, &Tags::new(), false);
        assert_eq!([16, 17, 18, 19].map(|id| sk.points[&id]), [(-0.0254, 0.0225), (1.0, 1.0), (0.0, 1.0), (0.0, 0.0)]);
        let curves: Vec<_> = entities(&b, 0, b.len()).into_iter().filter_map(|x| match x { Ent::S(id, a, c, flag, _) => Some((id, a, c, flag)), _ => None }).collect();
        assert_eq!(curves, vec![(16, 30, 6, 1), (17, 30, 6, 0)]);
    }
}

#[cfg(test)]
mod straight_side_tests {
    use super::*;

    #[test]
    fn a_side_the_records_draw_straight_is_a_line_though_a_centre_fits() {
        // a square's side about its centre, numbered as an arc by its handles
        let curves: IndexMap<(String, u16), Vec<u32>> = [((ARC.to_string(), 0), vec![1, 2])].into_iter().collect();
        for (straight, lines, arcs) in [(HashSet::from([(1, 2)]), 1, 0), (HashSet::new(), 0, 1)] {
            let mut sk = Sketch::new("s", 0);
            sk.points.extend([(1, (-0.01, 0.01)), (2, (0.01, 0.01)), (3, (0.0, 0.0))]);
            place_curves(&mut sk, &curves, &[3], &straight);
            assert_eq!((sk.lines.len(), sk.arcs.len()), (lines, arcs));
        }
    }
}
