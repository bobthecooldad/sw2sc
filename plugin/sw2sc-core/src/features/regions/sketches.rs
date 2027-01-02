use super::*;

/// Give each extrude the regions its record picks (`Feature::regions`), the sketches of each sweep
/// the curves of their chain, and each profile its curves by number (`Sketch::numbered`).
pub(crate) fn read(b: &[u8], feats: &mut [Feature]) {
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
    let profiles: BTreeSet<String> = feats.iter().filter(|f| matches!(f.kind.as_str(), "boss" | "cut" | "revolve" | "revcut" | "surface_revolve")).filter_map(|f| f.profile.clone()).collect();
    for name in profiles {
        let Some(f) = feats.iter_mut().rev().find(|g| g.kind == "sketch" && g.sketch.is_some() && g.name == name) else { continue };
        let start = f.offset;
        let sk = f.sketch.as_mut().unwrap();
        sk.numbered = numbered_curves(b, sk, start);
        sk.arc_senses = arc_senses(b, sk, start);
    }
}

/// `Sketch::arc_senses`: of each arc one curve record draws.
pub(super) fn arc_senses(b: &[u8], sk: &Sketch, start: usize) -> BTreeSet<(u32, u32, u32)> {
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

pub(super) fn read_regions(b: &[u8], feats: &mut [Feature]) {
    let sketches: BTreeMap<u32, usize> = feats.iter().enumerate().filter(|(_, f)| f.kind == "sketch" && f.sketch.is_some())
        .map(|(n, f)| (f.fid, n)).collect();
    let ids: BTreeSet<u32> = sketches.keys().copied().collect();
    for k in 0..feats.len() {
        if matches!(feats[k].kind.as_str(), "sweep" | "sweepcut" | "loft" | "loftcut" | "surface_revolve") {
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
            let (mut sk, mut regions) = picked_regions(b, from, feats[source].offset, &contours, to, &outlines, &bounds)?;
            if regions.iter().flatten().any(|(id, _)| id.starts_with('?')) {
                if let Some(resolved) = round_corner_regions(&sk, &regions, &bounds) { regions = resolved; }
            }
            close_by_bounds(&mut sk, &mut regions, &bounds);
            // (another feature uses the sketch as it is)
            if feats.iter().filter(|g| g.profile == f.profile).count() > 1 && !same_curves(to, &sk) {
                return Err(NO_CURVE.into());
            }
            Ok((sk, regions, bounds))
        });
        match got {
            Ok((sk, regions, bounds)) if regions.iter().flatten().any(|(id, _)| id.starts_with('?')) => {
                feats[k].regions_unread = NO_CURVE.into();
                feats[k].edge_regions = Some(Box::new((sk, regions)));
                feats[k].region_boxes = bounds;
            }
            Ok((mut sk, mut regions, _)) => {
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
pub(super) fn drop_crossed_circles(sk: &Sketch, regions: &mut Vec<Region>) {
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
pub(super) fn join_cut_circles(sk: &Sketch, regions: &mut Vec<Region>) {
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
pub(super) fn open_ended(sk: &Sketch, region: &Region) -> bool {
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
pub(super) fn set_aside_along(sk: &mut Sketch, named: &BTreeSet<String>) {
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
pub(super) fn set_aside_across(sk: &mut Sketch, regions: &[Region]) {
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
    // (but two regions of the same curves are told apart by their sides)
    let sets: Vec<BTreeSet<&str>> = loops.iter().map(|l| l.iter().copied().collect()).collect();
    let alike = sets.iter().enumerate().any(|(n, s)| sets[..n].contains(s));
    if by_curves && !alike || closed || regions.iter().flatten().any(|(_, side)| side.is_none()) {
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
