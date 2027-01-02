use super::*;

/// The two loose ends of a sketch whose drawn curves make no closed loop but one open chain,
/// each as (point id, the way out of the chain there, a unit vector). SolidWorks cuts one side
/// of such a profile, its ends on the part's outline; SolidCraft needs it closed.
pub fn open_chain_ends(sk: &Sketch) -> Option<[(u32, (f64, f64)); 2]> {
    if !sk.circles.is_empty() || !sk.ellipses.is_empty() || !sk.conics.is_empty() || !sk.splines.is_empty() || !loops(sk).is_empty() {
        return None;
    }
    let p = &sk.points;
    let mut at: IndexMap<(i64, i64), Vec<(u32, (f64, f64))>> = IndexMap::new();
    let unit = |x: f64, y: f64| {
        let l = x.hypot(y);
        (l > 1e-12).then(|| (x / l, y / l))
    };
    for (n, &(a, c)) in sk.lines.iter().enumerate() {
        if sk.construction.contains(&n) {
            continue;
        }
        for (e, o) in [(a, c), (c, a)] {
            let u = unit(p[&e].0 - p[&o].0, p[&e].1 - p[&o].1)?;
            at.entry(key9(p[&e])).or_default().push((e, u));
        }
    }
    for (n, &(a, c, ctr)) in sk.arcs.iter().enumerate() {
        if construction_arc(sk, n) {
            continue;
        }
        for (e, o) in [(a, c), (c, a)] {
            // the tangent at the end, leaving the arc
            let (rx, ry) = (p[&e].0 - p[&ctr].0, p[&e].1 - p[&ctr].1);
            let mut u = unit(-ry, rx)?;
            if u.0 * (p[&e].0 - p[&o].0) + u.1 * (p[&e].1 - p[&o].1) < 0.0 {
                u = (-u.0, -u.1);
            }
            at.entry(key9(p[&e])).or_default().push((e, u));
        }
    }
    let ends: Vec<(u32, (f64, f64))> = at.values().filter(|v| v.len() == 1).map(|v| v[0]).collect();
    if ends.len() != 2 || at.values().any(|v| v.len() > 2) {
        return None;
    }
    Some([ends[0], ends[1]])
}

/// Closes an open chain (see `open_chain_ends`) on one side: each end carried on far past the
/// sketch, then round on the side `side` (+1: left of the line from the first end to the
/// second, −1: right). The cut then takes everything on that side, as SolidWorks does where the
/// ends lie on the part's outline. False where the sketch is no such chain.
///
/// With `side` ±2 the ends are carried on along the line through them instead, away from each
/// other: a half circle's ends both leave it the same way, and carried on along it they close
/// nothing (a cut through a slot's middle on its arc, keeping the round end).
pub fn close_open_chain(sk: &mut Sketch, side: f64) -> bool {
    let Some([(a, mut ua), (b, mut ub)]) = open_chain_ends(sk) else { return false };
    let p = sk.points.clone();
    let side = if side.abs() > 1.5 {
        let (dx, dy) = (p[&a].0 - p[&b].0, p[&a].1 - p[&b].1);
        let l = dx.hypot(dy);
        if l < 1e-12 {
            return false;
        }
        ua = (dx / l, dy / l);
        ub = (-dx / l, -dy / l);
        side.signum()
    } else {
        side
    };
    let (mut lo, mut hi) = ((f64::INFINITY, f64::INFINITY), (f64::NEG_INFINITY, f64::NEG_INFINITY));
    for (x, y) in p.values() {
        lo = (lo.0.min(*x), lo.1.min(*y));
        hi = (hi.0.max(*x), hi.1.max(*y));
    }
    // ten times the sketch, at least 1 m: past any part it is drawn on
    let far = 10.0 * (hi.0 - lo.0).max(hi.1 - lo.1).max(0.1);
    let (pa, pb) = (p[&a], p[&b]);
    let (cx, cy) = (pb.0 - pa.0, pb.1 - pa.1);
    let l = cx.hypot(cy);
    if l < 1e-12 {
        return false;
    }
    let n = (-cy / l * side, cx / l * side);
    let a1 = (pa.0 + ua.0 * far, pa.1 + ua.1 * far);
    let b1 = (pb.0 + ub.0 * far, pb.1 + ub.1 * far);
    let a2 = (a1.0 + n.0 * 2.0 * far, a1.1 + n.1 * 2.0 * far);
    let b2 = (b1.0 + n.0 * 2.0 * far, b1.1 + n.1 * 2.0 * far);
    let base = sk.points.keys().copied().max().unwrap_or(0).max(30_000_000) + 1;
    let ids = [base, base + 1, base + 2, base + 3];
    for (id, q) in ids.iter().zip([a1, a2, b2, b1]) {
        sk.points.insert(*id, q);
    }
    for (s, e) in [(a, ids[0]), (ids[0], ids[1]), (ids[1], ids[2]), (ids[2], ids[3]), (ids[3], b)] {
        sk.lines.push((s, e));
    }
    true
}

/// An open contour's curves: those joined end to end with the most of them (a contour flange takes
/// one chain; a line apart from it, such as a centreline the file doesn't mark, is construction).
pub(super) fn main_chain(sk: &Sketch, cur: Vec<String>) -> Vec<String> {
    // the curves' ends, by where they are (two points of one place are one end)
    let at = |p: u32| sk.points.get(&p).map(|(u, v)| ((u * 1e7).round() as i64, (v * 1e7).round() as i64));
    let ends: Vec<Option<(Option<(i64, i64)>, Option<(i64, i64)>)>> = cur
        .iter()
        .map(|c| {
            let n: usize = c[1..].parse().ok()?;
            match &c[..1] {
                "l" => sk.lines.get(n - 1).map(|l| (at(l.0), at(l.1))),
                "a" => sk.arcs.get(n - 1).map(|a| (at(a.0), at(a.1))),
                "s" => sk.splines.get(n - 1).and_then(|s| Some((at(*s.first()?), at(*s.last()?)))),
                _ => None,
            }
        })
        .collect();
    if ends.iter().any(|e| e.is_none_or(|(a, b)| a.is_none() || b.is_none())) {
        return cur;
    }
    let ends: Vec<((i64, i64), (i64, i64))> = ends.into_iter().map(|e| { let (a, b) = e.unwrap(); (a.unwrap(), b.unwrap()) }).collect();
    let mut group: Vec<usize> = (0..cur.len()).collect();
    let find = |g: &Vec<usize>, mut i: usize| { while g[i] != i { i = g[i]; } i };
    for i in 0..cur.len() {
        for j in i + 1..cur.len() {
            let (a, b) = (ends[i], ends[j]);
            if a.0 == b.0 || a.0 == b.1 || a.1 == b.0 || a.1 == b.1 {
                let (ri, rj) = (find(&group, i), find(&group, j));
                group[rj] = ri;
            }
        }
    }
    let roots: Vec<usize> = (0..cur.len()).map(|i| find(&group, i)).collect();
    let mut count: HashMap<usize, usize> = HashMap::new();
    for r in &roots {
        *count.entry(*r).or_default() += 1;
    }
    if count.len() < 2 {
        return cur;
    }
    // the largest, where one is larger than every other
    let mut sizes: Vec<(usize, usize)> = count.into_iter().map(|(r, n)| (n, r)).collect();
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    if sizes[0].0 == sizes[1].0 {
        return cur;
    }
    cur.into_iter().zip(roots).filter(|(_, r)| *r == sizes[0].1).map(|(c, _)| c).collect()
}

/// (start, end) so that the arc runs anticlockwise from start to end as drawn.
pub fn arc_ends(sk: &Sketch, a: u32, c: u32, ctr: u32) -> (u32, u32) {
    let mut matching = sk.arcs.iter().enumerate().filter(|(_, &(x, y, q))|
        q == ctr && ((x == a && y == c) || (x == c && y == a))).map(|(n, _)| n);
    let index = matching.next().filter(|_| matching.next().is_none());
    if let Some(start) = index.and_then(|n| sk.arc_starts.get(&n)) {
        return if *start == a { (a, c) } else { (c, a) };   // its record says which way it is drawn
    }
    let (ends, along) = arc_turn(sk, a, c, ctr);
    let long = !along && index.is_some_and(|n| sk.long_arcs.contains(&n));
    if long { (ends.1, ends.0) } else { ends }
}

pub(crate) fn arc_ends_at(sk: &Sketch, n: usize) -> (u32, u32) {
    let (a, c, ctr) = sk.arcs[n];
    if let Some(start) = sk.arc_starts.get(&n) {
        return if *start == a { (a, c) } else { (c, a) };
    }
    let (ends, along) = arc_turn(sk, a, c, ctr);
    if !along && sk.long_arcs.contains(&n) { (ends.1, ends.0) } else { ends }
}

/// The arcs whose way round no line along them at either end settles (they run the shorter way
/// unless turned): the ones the search may also try the long way round.
pub fn short_arcs(sk: &Sketch) -> Vec<usize> {
    sk.arcs
        .iter()
        .enumerate()
        .filter(|(n, x)| !construction_arc(sk, *n) && !sk.arc_starts.contains_key(n) && key9(sk.points[&x.0]) != key9(sk.points[&x.1]) &&!arc_turn(sk, x.0, x.1, x.2).1)
        .map(|(n, _)| n)
        .collect()
}

/// arc_ends as drawn, and whether a line along the arc at one of its ends settled it.
pub(super) fn arc_turn(sk: &Sketch, a: u32, c: u32, ctr: u32) -> ((u32, u32), bool) {
    let p = &sk.points;
    let key = |pid: u32| key9(p[&pid]);
    let (cx, cy) = p[&ctr];
    for (e, other) in [(a, c), (c, a)] {
        for &(l1, l2) in &sk.lines {
            if key(e) != key(l1) && key(e) != key(l2) {
                continue;
            }
            let o = if key(e) == key(l1) { l2 } else { l1 };
            let (dx, dy) = (p[&e].0 - p[&o].0, p[&e].1 - p[&o].1);
            let (rx, ry) = (p[&e].0 - cx, p[&e].1 - cy);
            let l = dx.hypot(dy) * rx.hypot(ry);
            if l == 0.0 || (dx * rx + dy * ry).abs() > 1e-6 * l {
                continue;
            }
            let ccw_leaves = -ry * dx + rx * dy > 0.0;
            return (if ccw_leaves { (e, other) } else { (other, e) }, true);
        }
    }
    let ((ax, ay), (bx, by)) = (p[&a], p[&c]);
    let sweep = ((by - cy).atan2(bx - cx) - (ay - cy).atan2(ax - cx)).rem_euclid(2.0 * std::f64::consts::PI);
    let short = if sweep > std::f64::consts::PI + 1e-12 { (c, a) } else { (a, c) };
    // Prefer the far-side sweep when two parallel sides extend away from
    // the recorded centre. Both sweeps can close the profile, and the search
    // can try the complementary sweep.
    if !sk.srec_geom.iter().any(|((kind, _), &(x, y, q))| kind == "arc" &&
        q == Some(ctr) && ((x == a && y == c) || (x == c && y == a))) {
        return (short, false);
    }
    let mut sides = Vec::new();
    for e in [a, c] {
        let incident: Vec<u32> = sk.lines.iter().enumerate()
            .filter(|(n, _)| !sk.construction.contains(n))
            .filter_map(|(_, &(l1, l2))| {
                if key(e) == key(l1) { Some(l2) }
                else if key(e) == key(l2) { Some(l1) } else { None }
            }).collect();
        if incident.len() != 1 {
            return (short, false);
        }
        let (dx, dy) = (p[&incident[0]].0 - p[&e].0, p[&incident[0]].1 - p[&e].1);
        let (rx, ry) = (p[&e].0 - cx, p[&e].1 - cy);
        let (length, radius) = (dx.hypot(dy), rx.hypot(ry));
        if length < crate::features::TOL || radius < crate::features::TOL ||
            dx * rx + dy * ry <= 1e-6 * length * radius {
            return (short, false);
        }
        sides.push((dx / length, dy / length));
    }
    if (sides[0].0 - sides[1].0).hypot(sides[0].1 - sides[1].1) <= 1e-6 {
        ((short.1, short.0), false)
    } else {
        (short, false)
    }
}

pub type Poly = Vec<(f64, f64)>;

/// Points along an arc from its start to its end (counterclockwise), an eighth of a turn apart at most.
pub(super) fn arc_poly(sk: &Sketch, n: usize) -> Poly {
    use std::f64::consts::PI;
    let (a, _c, ctr) = sk.arcs[n];
    let p = &sk.points;
    let (cx, cy) = p[&ctr];
    let r = (p[&a].0 - cx).hypot(p[&a].1 - cy);
    let (a2, c2) = arc_ends_at(sk, n);
    let t0 = (p[&a2].1 - cy).atan2(p[&a2].0 - cx);
    let mut t1 = (p[&c2].1 - cy).atan2(p[&c2].0 - cx);
    if t1 <= t0 {
        t1 += 2.0 * PI;
    }
    let k = 2.max(((t1 - t0) / (PI / 8.0)).ceil() as usize);
    (0..=k)
        .map(|i| {
            let t = t0 + (t1 - t0) * i as f64 / k as f64;
            (cx + r * t.cos(), cy + r * t.sin())
        })
        .collect()
}

/// Closed loops of the sketch's curves: (curve ids as sketch_feature names them, a polygon
/// through the loop for nesting tests).
pub fn loops(sk: &Sketch) -> Vec<(Vec<String>, Poly)> {
    use std::f64::consts::PI;
    let p = &sk.points;
    let mut edges: Vec<(String, u32, u32, Poly)> = Vec::new();
    for (n, &(a, c)) in sk.lines.iter().enumerate() {
        if !sk.construction.contains(&n) {
            edges.push((format!("l{}", n + 1), a, c, vec![p[&a], p[&c]]));
        }
    }
    for (n, &(a, c, _)) in sk.arcs.iter().enumerate() {
        if construction_arc(sk, n) {
            continue; // construction arcs bound no profile, as construction lines
        }
        edges.push((format!("a{}", n + 1), a, c, arc_poly(sk, n)));
    }
    for (n, &(a, b, apex, rho)) in sk.conics.iter().enumerate() {
        // the rational quadratic from a to b about the apex, its weight rho / (1 - rho)
        let w = rho / (1.0 - rho);
        let (pa, pb, px) = (p[&a], p[&b], p[&apex]);
        let poly = (0..=8).map(|i| {
            let t = i as f64 / 8.0;
            let (k0, k1, k2) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t) * w, t * t);
            let s = k0 + k1 + k2;
            ((k0 * pa.0 + k1 * px.0 + k2 * pb.0) / s, (k0 * pa.1 + k1 * px.1 + k2 * pb.1) / s)
        });
        edges.push((format!("n{}", n + 1), a, b, poly.collect()));
    }
    let mut out: Vec<(Vec<String>, Poly)> = Vec::new();
    for (n, fit) in sk.splines.iter().enumerate() {
        let mut poly = if sk.construction_splines.contains(&n) { Vec::new() } else { crate::features::splines::outline(sk, n) };
        if poly.is_empty() {
            continue;
        }
        let (a, c) = (fit[0], *fit.last().unwrap());
        if (p[&a].0 - p[&c].0).hypot(p[&a].1 - p[&c].1) < crate::features::TOL {      // (closed)
            poly.pop();
            out.push((vec![format!("s{}", n + 1)], poly));
        } else {
            edges.push((format!("s{}", n + 1), a, c, poly));
        }
    }
    for (n, &(ctr, r)) in sk.circles.iter().enumerate() {
        if sk.construction_circles.contains(&n) {
            continue; // construction circles bound no profile either
        }
        let (cx, cy) = p[&ctr];
        out.push((
            vec![format!("c{}", n + 1)],
            (0..16).map(|k| (cx + r * (2.0 * PI * k as f64 / 16.0).cos(), cy + r * (2.0 * PI * k as f64 / 16.0).sin())).collect(),
        ));
    }
    for (n, &(ctr, maj, r)) in sk.ellipses.iter().enumerate() {
        let (c, m) = (p[&ctr], p[&maj]);
        let a = (m.0 - c.0).hypot(m.1 - c.1);
        let (ex, ey) = ((m.0 - c.0) / a, (m.1 - c.1) / a);
        let at = |t: f64| (c.0 + a * t.cos() * ex - r * t.sin() * ey, c.1 + a * t.cos() * ey + r * t.sin() * ex);
        out.push((vec![format!("e{}", n + 1)], (0..32).map(|k| at(2.0 * PI * k as f64 / 32.0)).collect()));
    }
    let key = |pid: u32| key9(p[&pid]);
    let mut at: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, e) in edges.iter().enumerate() {
        at.entry(key(e.1)).or_default().push(i);
        at.entry(key(e.2)).or_default().push(i);
    }
    let mut used: HashSet<String> = HashSet::new();
    for e in &edges {
        if used.contains(&e.0) {
            continue;
        }
        let mut ids = vec![e.0.clone()];
        let mut poly = e.3.clone();
        let mut here = key(e.2);
        used.insert(e.0.clone());
        let start = key(e.1);
        let mut ok = false;
        for _ in 0..edges.len() {
            if here == start {
                ok = true;
                break;
            }
            let nxt: Vec<usize> = at.get(&here).map_or(vec![], |v| v.iter().copied().filter(|&i| !used.contains(&edges[i].0)).collect());
            if nxt.len() != 1 {
                break;
            }
            let x = &edges[nxt[0]];
            used.insert(x.0.clone());
            ids.push(x.0.clone());
            let fwd = key(x.1) == here;
            if fwd {
                poly.extend(x.3.iter().copied());
            } else {
                poly.extend(x.3.iter().rev().copied());
            }
            here = if fwd { key(x.2) } else { key(x.1) };
        }
        if ok {
            out.push((ids, poly));
        }
    }
    out
}

/// Exterior boundaries of line networks with internal dividing lines. This is
/// an alternative profile, checked against the rebuilt solid by the search.
pub fn outer_line_loops(sk: &Sketch) -> Option<Vec<(Vec<String>, Poly)>> {
    type K = (i64, i64);
    if !sk.arcs.is_empty() || !sk.circles.is_empty() || !sk.splines.is_empty() || sk.lines.len() > 128 {
        return None;
    }
    let mut points: HashMap<K, (f64, f64)> = HashMap::new();
    let mut edges: HashMap<(K, K), String> = HashMap::new();
    let mut adjacent: HashMap<K, Vec<K>> = HashMap::new();
    let mut vertices = Vec::new();
    let mut directed = Vec::new();
    let mut segments = Vec::new();
    for (i, &(a, b)) in sk.lines.iter().enumerate() {
        if sk.construction.contains(&i) { continue; }
        let (&pa, &pb) = (sk.points.get(&a)?, sk.points.get(&b)?);
        let (u, v) = (key9(pa), key9(pb));
        if u == v || edges.contains_key(&(u, v)) { return None; }
        for (k, p) in [(u, pa), (v, pb)] {
            if !adjacent.contains_key(&k) { vertices.push(k); }
            points.insert(k, p);
            adjacent.entry(k).or_default();
        }
        let name = format!("l{}", i + 1);
        edges.insert((u, v), name.clone());
        edges.insert((v, u), name);
        adjacent.get_mut(&u)?.push(v);
        adjacent.get_mut(&v)?.push(u);
        directed.extend([(u, v), (v, u)]);
        segments.push((u, v));
    }
    if !adjacent.values().any(|ns| ns.len() > 2) || adjacent.values().any(|ns| ns.len() < 2) { return None; }
    let xy = |p: K| (p.0 as f64 * 1e-9, p.1 as f64 * 1e-9);
    let cross = |a: K, b: K, c: K| {
        let (a, b, c) = (xy(a), xy(b), xy(c));
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    for (i, &(a, b)) in segments.iter().enumerate() {
        for &(c, d) in &segments[i + 1..] {
            let shared = [a, b].into_iter().find(|p| *p == c || *p == d);
            if let Some(p) = shared {
                let q = if a == p { b } else { a };
                let r = if c == p { d } else { c };
                let (p0, q0, r0) = (xy(p), xy(q), xy(r));
                if cross(p, q, r).abs() < 1e-18 && (q0.0-p0.0)*(r0.0-p0.0)+(q0.1-p0.1)*(r0.1-p0.1) > 0.0 { return None; }
            } else {
                let (a0, b0, c0, d0) = (xy(a), xy(b), xy(c), xy(d));
                if a0.0.max(b0.0) >= c0.0.min(d0.0) && c0.0.max(d0.0) >= a0.0.min(b0.0)
                    && a0.1.max(b0.1) >= c0.1.min(d0.1) && c0.1.max(d0.1) >= a0.1.min(b0.1)
                    && cross(a,b,c)*cross(a,b,d) <= 0.0 && cross(c,d,a)*cross(c,d,b) <= 0.0 { return None; }
            }
        }
    }
    for (&p, ns) in &mut adjacent {
        ns.sort_by(|&a, &b| ((a.1-p.1) as f64).atan2((a.0-p.0) as f64).total_cmp(&((b.1-p.1) as f64).atan2((b.0-p.0) as f64)));
    }
    let mut visited = HashSet::new();
    let mut faces = Vec::new();
    for &(a, b) in &directed {
        if visited.contains(&(a, b)) { continue; }
        let (mut u, mut v) = (a, b);
        let mut ring = Vec::new();
        let mut area = 0.0;
        while visited.insert((u, v)) {
            ring.push((u, v));
            let (p, q) = (xy(u), xy(v));
            area += p.0*q.1 - q.0*p.1;
            let ns = adjacent.get(&v)?;
            let pos = ns.iter().position(|&x| x == u)?;
            (u, v) = (v, ns[(pos + ns.len() - 1) % ns.len()]);
        }
        if (u, v) != (a, b) { return None; }
        faces.push((ring, area / 2.0));
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for p in vertices {
        if seen.contains(&p) { continue; }
        let mut component = HashSet::new();
        let mut todo = vec![p];
        while let Some(q) = todo.pop() {
            if component.insert(q) { todo.extend(adjacent.get(&q)?.iter().copied()); }
        }
        seen.extend(component.iter().copied());
        let (ring, area) = faces.iter().filter(|(r, _)| component.contains(&r[0].0))
            .reduce(|a, b| if b.1.abs() > a.1.abs() { b } else { a })?;
        if area.abs() < 1e-18 || ring.iter().map(|(a, _)| *a).collect::<HashSet<_>>().len() != ring.len() { return None; }
        let ids: Option<Vec<_>> = ring.iter().map(|e| edges.get(e).cloned()).collect();
        let poly: Option<Vec<_>> = ring.iter().map(|(a, _)| points.get(a).copied()).collect();
        result.push((ids?, poly?));
    }
    Some(result)
}

pub fn inside(pt: (f64, f64), poly: &[(f64, f64)]) -> bool {
    let (x, y) = pt;
    let mut c = false;
    let n = poly.len();
    for i in 0..n {
        let ((x1, y1), (x2, y2)) = (poly[i], poly[(i + 1) % n]);
        let dy = if y2 - y1 != 0.0 { y2 - y1 } else { 1e-30 };
        if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / dy + x1 {
            c = !c;
        }
    }
    c
}

/// Lines a revolve can turn about, with origin-aligned lines considered first.
pub fn revolve_axes(sk: &Sketch) -> Vec<String> {
    let in_loops: HashSet<String> = loops(sk).into_iter().flat_map(|(ids, _)| ids).collect();
    let mut free: Vec<usize> = (0..sk.lines.len()).filter(|n| !in_loops.contains(&format!("l{}", n + 1))).collect();
    let origin_axis = |n: usize| {
        let (a, b) = sk.lines[n];
        let (Some(&(ax, ay)), Some(&(bx, by))) = (sk.points.get(&a), sk.points.get(&b)) else { return false };
        let length = (bx - ax).hypot(by - ay);
        length > 1e-12 && ax.hypot(ay).min(bx.hypot(by)) <= 1e-9
            && (bx - ax).abs().min((by - ay).abs()) <= length * 1e-4
    };
    free.sort_by_key(|n| (!origin_axis(*n), !sk.construction.contains(n))); // stable
    free.into_iter().map(|n| format!("l{}", n + 1)).collect()
}

/// What a revolve may turn about, most likely first.
pub fn revolve_axis_options(sk: &Sketch) -> Vec<Value> {
    let free = revolve_axes(sk);
    let in_loops: BTreeSet<String> = loops(sk).into_iter().flat_map(|(ids, _)| ids).filter(|c| c.starts_with('l')).collect();
    let mut out: Vec<Value> = free.iter().map(|c| json!({"type": "sketch_line", "curve": c})).collect();
    out.push(json!({"type": "sketch_axis", "axis": "x"}));
    out.push(json!({"type": "sketch_axis", "axis": "y"}));
    out.extend(in_loops.iter().map(|c| json!({"type": "sketch_line", "curve": c})));
    out
}

/// A construction line on a sketch axis can close an otherwise open revolved profile.
/// Only offer a unique connected path on one side of the axis. The caller verifies the solid.
pub fn revolve_closures(sk: &Sketch) -> Vec<(usize, &'static str, Vec<String>)> {
    if !profile_loops(sk).is_empty() { return vec![]; }
    axis_paths(sk, false)
}

/// A profile drawn on both sides of a line on a sketch axis, with that line's ends part way along
/// other lines: those lines split there, and the outline on one side (either turns into the same
/// solid). Returns the axis line, the sketch axis, the splits and the half's curves.
pub fn revolve_halves(sk: &Sketch) -> Vec<(usize, &'static str, crate::line_regions::Splits, Vec<String>)> {
    let mut out = Vec::new();
    for line in 0..sk.lines.len() {
        let (a, b) = sk.lines[line];
        let (Some(&pa), Some(&pb)) = (sk.points.get(&a), sk.points.get(&b)) else { continue };
        let Some(coord) = [1usize, 0].into_iter().find(|&c| {
            let v = |p: (f64, f64)| if c == 0 { p.0 } else { p.1 };
            v(pa).abs() <= 1e-9 && v(pb).abs() <= 1e-9
        }) else { continue };
        let mut splits = Vec::new();
        for (i, &(p, q)) in sk.lines.iter().enumerate().filter(|(i, _)| *i != line && !sk.construction.contains(i)) {
            let (Some(&u), Some(&v)) = (sk.points.get(&p), sk.points.get(&q)) else { continue };
            let d = (v.0 - u.0, v.1 - u.1);
            let len2 = d.0 * d.0 + d.1 * d.1;
            if len2 <= 1e-18 { continue; }
            let mut on: Vec<_> = [(a, pa), (b, pb)].into_iter().filter_map(|(id, at)| {
                let w = (at.0 - u.0, at.1 - u.1);
                let t = (w.0 * d.0 + w.1 * d.1) / len2;
                ((w.0 * d.1 - w.1 * d.0).abs() <= 1e-9 * len2.sqrt() && t > 1e-6 && t < 1.0 - 1e-6).then_some((t, id))
            }).collect();
            if on.is_empty() { continue; }
            on.sort_by(|x, y| x.0.total_cmp(&y.0));
            let mut pts = vec![p];
            pts.extend(on.into_iter().map(|x| x.1));
            pts.push(q);
            splits.push((i, pts));
        }
        if splits.is_empty() { continue; }
        let mut cut = sk.clone();
        cut.construction.insert(line);
        for (i, pts) in &splits {
            cut.construction.insert(*i);
            for pair in pts.windows(2) { cut.lines.push((pair[0], pair[1])); }
        }
        let axis = if coord == 1 { "x" } else { "y" };
        if let Some((_, _, curves)) = axis_paths(&cut, true).into_iter().find(|x| x.0 == line && x.1 == axis) {
            out.push((line, axis, splits, curves));
        }
    }
    out
}

/// Whether every end of the drawn lines has its mirror image across the sketch axis.
pub fn mirrored_about(sk: &Sketch, axis: &str) -> bool {
    let ends: Vec<(f64, f64)> = sk.lines.iter().enumerate().filter(|(i, _)| !sk.construction.contains(i))
        .flat_map(|(_, &(a, b))| [a, b]).filter_map(|p| sk.points.get(&p).copied()).collect();
    ends.iter().all(|&(x, y)| {
        let at = if axis == "x" { (x, -y) } else { (-x, y) };
        ends.iter().any(|&(u, v)| (u - at.0).abs() <= 1e-9 && (v - at.1).abs() <= 1e-9)
    })
}

/// The paths that close along a construction line on a sketch axis: a unique one, or with
/// `either`, the first of one on each side.
pub(super) fn axis_paths(sk: &Sketch, either: bool) -> Vec<(usize, &'static str, Vec<String>)> {
    if sk.lines.len() + sk.arcs.len() > 128 { return vec![]; }
    type K = (i64, i64);
    #[derive(Clone)]
    struct Edge { id: String, a: K, b: K, side: i8 }
    fn paths(at: K, end: K, side: i8, edges: &[Edge], visited: &mut HashSet<K>,
             path: &mut Vec<String>, found: &mut Vec<Vec<String>>, budget: &mut usize) {
        if found.len() >= 2 || *budget == 0 || path.len() > 64 { return; }
        *budget -= 1;
        if at == end {
            if path.len() >= 2 { found.push(path.clone()); }
            return;
        }
        for e in edges.iter().filter(|e| e.side == side && (e.a == at || e.b == at)) {
            let next = if e.a == at { e.b } else { e.a };
            if !visited.insert(next) { continue; }
            path.push(e.id.clone());
            paths(next, end, side, edges, visited, path, found, budget);
            path.pop();
            visited.remove(&next);
        }
    }
    let mut out = Vec::new();
    for &line in &sk.construction {
        let Some(&(a, b)) = sk.lines.get(line) else { continue };
        let (Some(&a), Some(&b)) = (sk.points.get(&a), sk.points.get(&b)) else { continue };
        let (ka, kb) = (key9(a), key9(b));
        if ka == kb { continue; }
        for (axis, coord) in [("x", 1usize), ("y", 0usize)] {
            let component = |p: (f64, f64)| if coord == 0 { p.0 } else { p.1 };
            if component(a).abs() > 1e-9 || component(b).abs() > 1e-9 { continue; }
            let mut edges = Vec::new();
            let mut add_edge = |id: String, p: (f64, f64), q: (f64, f64), samples: Vec<(f64, f64)>| {
                let side = if samples.iter().all(|&p| component(p) >= -1e-9) && samples.iter().any(|&p| component(p) > 1e-9) { 1 }
                    else if samples.iter().all(|&p| component(p) <= 1e-9) && samples.iter().any(|&p| component(p) < -1e-9) { -1 } else { 0 };
                if side != 0 && key9(p) != key9(q) { edges.push(Edge { id, a: key9(p), b: key9(q), side }); }
            };
            for (i, &(p, q)) in sk.lines.iter().enumerate().filter(|(i, _)| !sk.construction.contains(i)) {
                if let (Some(&p), Some(&q)) = (sk.points.get(&p), sk.points.get(&q)) { add_edge(format!("l{}", i + 1), p, q, vec![p, q]); }
            }
            for (i, &(p, q, _)) in sk.arcs.iter().enumerate().filter(|(i, _)| !construction_arc(sk, *i)) {
                if let (Some(&p0), Some(&q0)) = (sk.points.get(&p), sk.points.get(&q)) {
                    add_edge(format!("a{}", i + 1), p0, q0, arc_poly(sk, i));
                }
            }
            let mut found = Vec::new();
            let mut budget = 512;
            for side in [-1, 1] {
                let mut visited = HashSet::from([ka]);
                paths(ka, kb, side, &edges, &mut visited, &mut Vec::new(), &mut found, &mut budget);
            }
            if budget > 0 && (found.len() == 1 || (either && found.len() == 2)) {
                let mut path = found.swap_remove(0);
                path.push(format!("l{}", line + 1));
                out.push((line, axis, path));
            }
        }
    }
    out.sort_by_key(|x| x.0);
    out
}

/// The loops to extrude: those nested inside an even number of others.
pub fn profile_loops(sk: &Sketch) -> Vec<Vec<String>> {
    profile_loops_skip(sk, &[])
}

/// Construction flags can disagree with the endpoint handles. Offer only isolated,
/// unbranched straight cycles with at least half of their sides already drawn.
/// The rebuild search still has to verify the resulting solid against the reference.
pub fn recoverable_profile_lines(sk: &Sketch) -> Vec<usize> {
    if !sk.arcs.is_empty() || !sk.circles.is_empty() || !sk.ellipses.is_empty()
        || !sk.conics.is_empty() || !sk.splines.is_empty() || sk.lines.len() > 128 {
        return vec![];
    }
    type K = (i64, i64);
    let mut occupied: HashSet<K> = HashSet::new();
    for (ids, _) in loops(sk) {
        for id in ids {
            if let Some(n) = id.strip_prefix('l').and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1)) {
                if let Some(&(a, b)) = sk.lines.get(n) {
                    if let (Some(a), Some(b)) = (sk.points.get(&a), sk.points.get(&b)) {
                        occupied.extend([key9(*a), key9(*b)]);
                    }
                }
            }
        }
    }
    if occupied.is_empty() {
        let on = continued_chain(sk);
        if !on.is_empty() {
            return on;
        }
    }
    let mut edges: Vec<(usize, K, K)> = Vec::new();
    let mut seen = HashSet::new();
    for (i, &(a, b)) in sk.lines.iter().enumerate() {
        let (Some(&a), Some(&b)) = (sk.points.get(&a), sk.points.get(&b)) else { return vec![] };
        if ![a.0, a.1, b.0, b.1].iter().all(|x| x.is_finite()) { return vec![]; }
        let (a, b) = (key9(a), key9(b));
        if a == b || occupied.contains(&a) || occupied.contains(&b) { continue; }
        if !seen.insert(if a < b { (a, b) } else { (b, a) }) { return vec![]; }
        edges.push((i, a, b));
    }
    // Remove dangling lines, including construction diagonals that end outside a cycle.
    loop {
        let mut degree: HashMap<K, usize> = HashMap::new();
        for &(_, a, b) in &edges { *degree.entry(a).or_default() += 1; *degree.entry(b).or_default() += 1; }
        let before = edges.len();
        edges.retain(|(_, a, b)| degree[a] >= 2 && degree[b] >= 2);
        if edges.len() == before { break; }
    }
    let mut remaining: HashSet<usize> = edges.iter().map(|e| e.0).collect();
    let mut promoted = Vec::new();
    while let Some(&start) = remaining.iter().min() {
        let mut vertices: HashSet<K> = HashSet::new();
        let mut component = Vec::new();
        let first = edges.iter().find(|e| e.0 == start).unwrap();
        vertices.extend([first.1, first.2]);
        loop {
            let before = component.len();
            for &(i, a, b) in &edges {
                if remaining.contains(&i) && (vertices.contains(&a) || vertices.contains(&b)) {
                    remaining.remove(&i);
                    vertices.extend([a, b]);
                    component.push((i, a, b));
                }
            }
            if component.len() == before { break; }
        }
        let mut degree: HashMap<K, usize> = HashMap::new();
        for &(_, a, b) in &component { *degree.entry(a).or_default() += 1; *degree.entry(b).or_default() += 1; }
        let drawn = component.iter().filter(|(i, _, _)| !sk.construction.contains(i)).count();
        if component.len() >= 3 && degree.values().all(|&n| n == 2) && drawn >= 2 && drawn * 2 >= component.len() {
            promoted.extend(component.iter().filter(|(i, _, _)| sk.construction.contains(i)).map(|e| e.0));
        }
    }
    promoted.sort_unstable();
    promoted
}

/// Where a sketch draws one open chain and a single construction line runs on from an end of it to
/// a point of no other drawn line: that line may be the chain's last side, its flag misleading.
pub(super) fn continued_chain(sk: &Sketch) -> Vec<usize> {
    let mut ends = Vec::new();
    for &(a, b) in &sk.lines {
        let (Some(&a), Some(&b)) = (sk.points.get(&a), sk.points.get(&b)) else { return vec![] };
        ends.push((key9(a), key9(b)));
    }
    let drawn: Vec<usize> = (0..ends.len()).filter(|i| !sk.construction.contains(i)).collect();
    let mut degree: HashMap<(i64, i64), usize> = HashMap::new();
    for &i in &drawn {
        *degree.entry(ends[i].0).or_default() += 1;
        *degree.entry(ends[i].1).or_default() += 1;
    }
    let open: Vec<(i64, i64)> = degree.iter().filter(|(_, &n)| n == 1).map(|(k, _)| *k).collect();
    let Some(&first) = drawn.first() else { return vec![] };
    let mut reached = HashSet::from([ends[first].0, ends[first].1]);
    for _ in &drawn {
        for &i in &drawn {
            if reached.contains(&ends[i].0) || reached.contains(&ends[i].1) {
                reached.extend([ends[i].0, ends[i].1]);
            }
        }
    }
    if open.len() != 2 || degree.values().any(|&n| n > 2) || reached.len() != degree.len() {
        return vec![];
    }
    let mut found = Vec::new();
    for end in open {
        let on: Vec<usize> = sk.construction.iter().copied().filter(|&i| {
            ends.get(i).is_some_and(|&(a, b)| (a == end && !degree.contains_key(&b)) || (b == end && !degree.contains_key(&a)))
        }).collect();
        if let [one] = on[..] {
            found.push(one);
        }
    }
    found.sort_unstable();
    found
}

#[cfg(test)]
mod profile_line_tests {
    use super::*;

    #[test]
    fn revolve_considers_origin_aligned_lines_before_diagonals() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(3.,0.0001)),(3,(1.,2.)),(4,(4.,5.))]);
        sk.lines = vec![(3,4),(1,2)];
        sk.construction.insert(0);
        assert_eq!(revolve_axes(&sk), vec!["l2", "l1"]);
        sk.points.insert(2, (3., 1.));
        assert_eq!(revolve_axes(&sk), vec!["l1", "l2"]);
    }

    #[test]
    fn isolated_cycles_can_recover_conflicting_side_flags() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(4.,0.)),(3,(4.,4.)),(4,(0.,4.)),
                          (5,(6.,0.)),(6,(8.,0.)),(7,(8.,2.)),(8,(6.,2.))]);
        sk.lines = vec![(1,2),(2,3),(3,4),(4,1),(5,6),(6,7),(7,8),(8,5)];
        sk.construction.extend([5,7]);
        assert_eq!(recoverable_profile_lines(&sk), vec![5,7]);
        sk.construction.insert(6);
        assert!(recoverable_profile_lines(&sk).is_empty());
        sk.lines.push((5,7));
        assert!(recoverable_profile_lines(&sk).is_empty());
    }

    #[test]
    fn a_construction_line_running_on_from_an_open_chain_may_be_its_last_side() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(4.,0.)),(3,(16.,13.)),(4,(53.,16.)),(5,(48.,13.))]);
        sk.lines = vec![(1,2),(2,3),(3,4)];
        sk.construction.insert(2);
        assert_eq!(recoverable_profile_lines(&sk), vec![2]);
        // two construction lines at that end: which one is the side isn't known
        sk.lines.push((3,5));
        sk.construction.insert(3);
        assert!(recoverable_profile_lines(&sk).is_empty());
    }

    #[test]
    fn a_profile_on_both_sides_of_a_line_on_the_axis_gives_one_half() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(0.,4.)),(3,(1.,-2.)),(4,(1.,2.)),(5,(0.,2.)),(6,(0.,-2.))]);
        sk.points.insert(1, (1., 0.));
        sk.points.insert(2, (3., 0.));
        // a square astride the x axis, and a line along the axis from one side to the other
        sk.points.extend([(7,(1.,2.)),(8,(3.,2.)),(9,(3.,-2.)),(10,(1.,-2.))]);
        sk.lines = vec![(7,8),(8,9),(9,10),(10,7),(1,2)];
        let got = revolve_halves(&sk);
        assert_eq!(got.len(), 1);
        let (line, axis, splits, curves) = &got[0];
        assert_eq!((*line, *axis, curves.len()), (4, "x", 4));
        assert_eq!(splits, &vec![(1, vec![8, 2, 9]), (3, vec![10, 1, 7])]);
        sk.lines.pop();
        assert!(revolve_halves(&sk).is_empty());
    }
    #[test]
    fn revolve_closes_only_a_unique_path_on_one_side_of_the_axis() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(0.,3.)),(3,(2.,0.)),(4,(2.,3.)),(5,(1.,1.))]);
        sk.lines = vec![(1,2),(1,3),(3,4),(4,2)];
        sk.construction.insert(0);
        assert_eq!(revolve_closures(&sk), vec![(0,"y",vec!["l2".into(),"l3".into(),"l4".into(),"l1".into()])]);
        sk.lines.extend([(1,5),(5,2)]);
        assert!(revolve_closures(&sk).is_empty());
    }
}
