use super::*;

pub(super) fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

pub(super) type Point = (u32, f64, f64, bool);
/// A curve record: (first end, last end, tail), whether it is drawn anticlockwise.
pub(super) type Record = (u16, u16, [u16; 6], bool);

/// The curve the records of one number are: a sketch can hold a curve's record twice, and the
/// number stands for that curve where every one of them is the same curve.
pub(super) fn one_curve(sk: &mut Sketch, records: &[Record], points: &[Point]) -> Option<(Record, (char, usize, bool))> {
    let (&first, rest) = records.split_first()?;
    let got = curve(sk, &first, points)?;
    rest.iter().all(|x| curve(sk, x, points) == Some(got)).then_some((first, got))
}

/// The one curve of the sketch a curve record is, and whether the record runs along it (for an arc
/// or a circle: anticlockwise, as SolidCraft's do). A curve the handles do not give is added: the
/// record has all of it, its ends and centre being points of the sketch.
pub(super) fn curve(sk: &mut Sketch, record: &Record, points: &[Point]) -> Option<(char, usize, bool)> {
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
    if crate::features::splines::is_record(&tail) {
        let found: Vec<_> = sk.splines.iter().enumerate().map(|(n, f)| (n, f[0], f[f.len() - 1]))
            .filter(|x| ends(x.1, x.2) || ends(x.2, x.1)).map(|x| ('s', x.0, near(x.1, pa))).collect();
        return (found.len() == 1).then(|| found[0]);
    }
    if let (true, [('a', m, _), ('a', n, _)]) = (round && !whole, &found[..]) {      // the two parts of one circle
        // (each runs from the end the other ends at)
        let part = part_of_circle(sk, *m, *n, if anticlockwise { pa } else { pc })?;
        return Some(('a', part, anticlockwise));
    }
    // (a line or a circle drawn twice over is one curve: the drawn one stands for it)
    if found.len() > 1 && found.iter().all(|x| x.0 != 'a') {
        let drawn = |x: &&(char, usize, bool)| !if x.0 == 'l' { &sk.construction } else { &sk.construction_circles }.contains(&x.1);
        return found.iter().find(drawn).or(found.first()).copied();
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
pub(super) fn part_of_circle(sk: &mut Sketch, m: usize, n: usize, start: (f64, f64)) -> Option<usize> {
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
