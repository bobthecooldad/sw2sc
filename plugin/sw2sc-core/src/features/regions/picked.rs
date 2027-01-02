use super::*;

pub(super) fn picked_contours(b: &[u8], start: usize, end: usize, sketches: &BTreeSet<u32>) -> Option<Result<(u32, Vec<Vec<Edge>>, Vec<[f64; 4]>), String>> {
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
    // (all boxes are of one class; a region whose box does not read has none)
    let class = bounds.iter().flatten().next().map(|x| x.0.clone());
    let bounds: Vec<_> = if bounds.iter().flatten().all(|x| Some(&x.0) == class.as_ref()) {
        bounds.into_iter().map(|x| x.map_or([f64::NAN; 4], |x| x.1)).collect()
    } else { Vec::new() };
    Some(Ok((known?.0, out, bounds)))
}

/// Where the class that ends at p starts, as its number or as the declaration of `name`.
pub(super) fn class_before(b: &[u8], p: usize, name: &[u8]) -> Option<usize> {
    let declared = p.checked_sub(name.len() + 6)?;
    if b[declared + 6..p] == *name && b[declared..declared + 2] == [0xff, 0xff] {
        return Some(declared);
    }
    (b[p - 1] >= 0x80).then_some(p - 2)
}

/// Whether the list of outlines whose first has its count at p picks none of them, whichever are
/// named, only the sketch they belong to: `<u16 kind> <suObArray class> <u16 count> <moSketchChain_c class>`
/// goes before it, and the kind is 2 there, 1 where it picks the outlines.
pub(super) fn whole_sketch(b: &[u8], p: usize) -> bool {
    let kind = || {
        let count = class_before(b, p, b"moSketchChain_c")?.checked_sub(2)?;
        class_before(b, count, b"suObArray")?.checked_sub(2)
    };
    kind().is_some_and(|k| u16_at(b, k) == 2)
}

/// The outlines picked in b[start..end], in order, each as the segment numbers it is named by; none
/// where the list only names the sketch they belong to.
pub(super) fn picked_outlines(b: &[u8], start: usize, end: usize) -> Vec<Vec<u32>> {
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
pub(super) fn rings(edges: &[Edge]) -> Option<Vec<Vec<&Edge>>> {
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
pub(super) fn with_closing_edge(edges: &[Edge]) -> Option<Vec<Edge>> {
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

pub(super) fn closed_runs<'a>(edges: &[&'a Edge]) -> Option<Vec<Vec<&'a Edge>>> {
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
pub(super) fn side_classes(b: &[u8], contours: &[Vec<Edge>]) -> Vec<(Class, &'static str)> {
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
