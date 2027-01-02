use super::*;

/// A sketch's point records, and its curve records by segment number.
pub(super) fn numbered(b: &[u8], start: usize, end: usize) -> (Vec<Point>, HashMap<u32, Vec<Record>>) {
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
pub(super) fn arc_start(sk: &Sketch, n: usize, record: &Record, points: &[Point]) -> u32 {
    let from = points[if record.3 { record.0 } else { record.1 } as usize];
    let (u, v, _) = sk.arcs[n];
    let far = |pid: u32| dist(sk.points[&pid], (from.1, from.2));
    if far(v) < far(u) { v } else { u }
}

/// The sketch's curves its chain record names, in order (`Sketch::chain`), where each runs on from
/// the one before; empty where one is not in the sketch, or they do not join. The arcs among them
/// then run the way their records say.
pub(super) fn chain_curves(b: &[u8], sk: &mut Sketch, start: usize) -> Vec<String> {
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
pub(super) fn numbered_curves(b: &[u8], sk: &mut Sketch, start: usize) -> BTreeMap<u32, String> {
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
pub(super) fn mark_construction(b: &[u8], sk: &mut Sketch, start: usize) {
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
pub(super) fn settle_centres(b: &[u8], sk: &mut Sketch, start: usize) {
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
pub(super) fn circles_to_arcs(b: &[u8], sk: &mut Sketch, start: usize) {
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
pub(super) fn twice_circles(b: &[u8], sk: &Sketch, start: usize) -> BTreeSet<usize> {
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
pub(super) fn recentre_circles(b: &[u8], sk: &mut Sketch, start: usize) {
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
