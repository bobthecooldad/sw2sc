use super::*;

/// Assignments of SolidWorks faces to SolidCraft's that make every edge in `sw_edges` an edge of
/// `sc_edges` (see the Python for the search).
#[allow(clippy::too_many_arguments)]
pub fn solve(
    sw_edges: &[Edge], sc_edges: &[ScEdge], design_id: &HashMap<u32, Vec<i64>>, sketch_curves: &HashMap<i64, Vec<String>>,
    known: Option<&[Amap]>, blends: &HashMap<i64, Vec<String>>, ends: &[Edge], all_edges: &[ScEdge],
) -> Vec<Solution> {
    solve_skipping(sw_edges, sc_edges, design_id, sketch_curves, known, blends, ends, all_edges, 0, false, &|| false)
}

/// `solve`, leaving out up to `max_skip` of SolidWorks' edges that no assignment can name at all
/// (each answer then has fewer edges; those with more come first). It stops once `late`, with what it
/// has: a search over many edges can take minutes, and nothing is built after that.
#[allow(clippy::too_many_arguments)]
pub(super) fn solve_skipping(
    sw_edges: &[Edge], sc_edges: &[ScEdge], design_id: &HashMap<u32, Vec<i64>>, sketch_curves: &HashMap<i64, Vec<String>>,
    known: Option<&[Amap]>, blends: &HashMap<i64, Vec<String>>, ends: &[Edge], all_edges: &[ScEdge], max_skip: usize, distinct: bool, late: &dyn Fn() -> bool,
) -> Vec<Solution> {
    if max_skip == 0 && sides_clash(sw_edges, sc_edges, design_id, sketch_curves, known, blends, ends, all_edges, distinct, late) {
        return vec![];
    }
    search(sw_edges, sc_edges, design_id, sketch_curves, known, blends, ends, all_edges, max_skip, distinct, None, BUDGET, late).0
}

/// Whether the edges on one feature's sides can't all be named whatever the others are: searched by
/// themselves, its own sides told apart and any other feature's taken as they come. Over all the
/// edges that shows only once every way to name the others has been tried, which takes seconds.
#[allow(clippy::too_many_arguments)]
fn sides_clash(
    sw_edges: &[Edge], sc_edges: &[ScEdge], design_id: &HashMap<u32, Vec<i64>>, sketch_curves: &HashMap<i64, Vec<String>>,
    known: Option<&[Amap]>, blends: &HashMap<i64, Vec<String>>, ends: &[Edge], all_edges: &[ScEdge], distinct: bool, late: &dyn Fn() -> bool,
) -> bool {
    let features: BTreeSet<u32> = sw_edges.iter().flat_map(|e| [e.0, e.1]).filter(|r| r.side).map(|r| r.fid).collect();
    features.into_iter().any(|fid| {
        let here: Vec<usize> = (0..sw_edges.len()).filter(|&i| [sw_edges[i].0, sw_edges[i].1].iter().any(|r| r.side && r.fid == fid)).collect();
        if here.len() == sw_edges.len() {
            return false; // (that is the whole search)
        }
        let of = |all: &[Edge]| -> Vec<Edge> { if all.len() == sw_edges.len() { here.iter().map(|&i| all[i]).collect() } else { vec![] } };
        let (found, whole) = search(&of(sw_edges), sc_edges, design_id, sketch_curves, known, blends, &of(ends), all_edges, 0, distinct, Some(fid), BUDGET / 20, late);
        found.is_empty() && whole
    })
}

/// `solve_skipping`, and whether it looked at everything (neither time nor its budget ran out).
/// With `only`, that feature's sides alone are told apart: another's side can be any of its
/// feature's, so that finding nothing holds for every set of edges these are among.
#[allow(clippy::too_many_arguments)]
fn search(
    sw_edges: &[Edge], sc_edges: &[ScEdge], design_id: &HashMap<u32, Vec<i64>>, sketch_curves: &HashMap<i64, Vec<String>>,
    known: Option<&[Amap]>, blends: &HashMap<i64, Vec<String>>, ends: &[Edge], all_edges: &[ScEdge], max_skip: usize, distinct: bool, only: Option<u32>, budget: usize, late: &dyn Fn() -> bool,
) -> (Vec<Solution>, bool) {
    if late() {
        return (vec![], false);
    }
    let other = |r: &FaceRef| r.side && only.is_some_and(|fid| fid != r.fid);
    let kinds_fit = |r: &FaceRef, face: &ScFace| -> bool {
        if !design_id.get(&r.fid).is_some_and(|ds| ds.contains(&face.1)) {
            return false;
        }
        let d = face.1;
        if !r.side {
            return face.0 == "end";
        }
        face.0 == if blends.contains_key(&d) { "blend" } else { "side" }
    };
    // SolidWorks gives the faces a mirror or pattern copied one number for all of them or several, so
    // such a reference can be any of its copies and is bound to none. Beside one, a face can be a
    // copy of its own (`F8:side:l1@1` for a side of F8)
    let copy_of = |r: &FaceRef, face: &ScFace, beside_copy: bool| -> bool {
        r.side && face.2.contains('@') && design_id.get(&r.fid).is_some_and(|ds| ds.contains(&face.1)
            || beside_copy && ds.iter().any(|d| face.2.starts_with(&format!("F{d}:side:"))))
    };
    let copied_ref = |r: &FaceRef| r.side && design_id.get(&r.fid)
        .is_some_and(|ds| sc_edges.iter().flat_map(|e| [&e.0 .0, &e.0 .1]).any(|f| ds.contains(&f.1) && f.2.contains('@')));
    let copied: HashSet<FaceRef> = sw_edges.iter().flat_map(|e| [e.0, e.1]).collect::<HashSet<_>>().into_iter().filter(copied_ref).collect();
    let pair_fits = |a: &FaceRef, f1: &ScFace, b: &FaceRef, f2: &ScFace| (kinds_fit(a, f1) || copy_of(a, f1, copied.contains(b))) && (kinds_fit(b, f2) || copy_of(b, f2, copied.contains(a)));
    let can_be = |(a, b): &Edge, (f1, f2): &ScPair| pair_fits(a, f1, b, f2)
        || pair_fits(a, f2, b, f1)
        || (a == b && !copied.contains(a) && (kinds_fit(a, f1) || kinds_fit(a, f2)));
    // (an edge no edge of the body can be, by kind and feature alone: more than may be left out end
    // it here. `candidates_less_one` asks once for each edge and face, hundreds of times)
    if sw_edges.iter().filter(|e| !sc_edges.iter().any(|x| can_be(e, &x.0))).nth(max_skip).is_some() {
        return (vec![], true);
    }
    let all_edges = if all_edges.is_empty() { sc_edges } else { all_edges };
    let touching: HashSet<(ScFace, ScFace)> = all_edges.iter().map(|(fc, _, _)| key_pair(&fc.0, &fc.1)).collect();
    // (face ref, face ref) pairs that must touch: an edge's end faces border its faces
    let mut borders: HashMap<FaceRef, HashSet<FaceRef>> = HashMap::new();
    for ((a, b), e2) in sw_edges.iter().zip(ends.iter()) {
        for x in [e2.0, e2.1] {
            for y in [*a, *b] {
                if x != y && x.side && y.side {
                    borders.entry(x).or_default().insert(y);
                    borders.entry(y).or_default().insert(x);
                }
            }
        }
    }
    // the outline a side is of, as the number of the feature's sides that meet one after another (1:
    // a closed curve's, a hole's or a disc's), and in SolidWorks whether its edges name all of it
    let mut meets: HashMap<&ScFace, HashSet<&ScFace>> = HashMap::new();
    for (a, b) in all_edges.iter().map(|e| (&e.0 .0, &e.0 .1)).filter(|(a, b)| a != b && a.0 == "side" && b.0 == "side" && a.1 == b.1) {
        meets.entry(a).or_default().insert(b);
        meets.entry(b).or_default().insert(a);
    }
    let own: HashMap<FaceRef, HashSet<FaceRef>> = borders.iter().map(|(r, bs)| (*r, bs.iter().filter(|b| b.fid == r.fid).copied().collect())).collect();
    let outline: HashMap<FaceRef, (usize, bool)> = if ends.is_empty() { HashMap::new() } else {
        sw_edges.iter().flat_map(|e| [e.0, e.1]).filter(|r| r.side).map(|r| {
            let all = reached(r, &own);
            let whole = if all.len() == 1 { !borders.contains_key(&r) } else { all.iter().all(|x| own[x].len() > 1) };
            (r, (all.len(), whole))
        }).collect()
    };
    // a curve whose face comes in pieces can be several SolidWorks entities
    static PIECE: OnceLock<Regex> = OnceLock::new();
    let piece = PIECE.get_or_init(|| Regex::new(r"F(\d+):side:([A-Za-z]+\d+)(#\[[^\]]*\])").unwrap());
    let mut pieces: HashMap<(i64, String), HashSet<String>> = HashMap::new();
    for (_fc, _m, name) in all_edges {
        for m in piece.captures_iter(name) {
            pieces.entry((m[1].parse().unwrap_or(0), m[2].to_string())).or_default().insert(m[3].to_string());
        }
    }
    let split_n: HashMap<(i64, String), usize> = pieces.into_iter().map(|(k, v)| (k, v.len())).collect();
    // Faces and edge names as numbers: the search below looks at each a great many times.
    struct Face<'a> {
        face: &'a ScFace,
        /// A side face that a side reference to its feature can be.
        in_pool: bool,
        /// How many SolidWorks entities it can stand for.
        hosts: usize,
        /// How many of its feature's sides are of the same outline.
        outline: usize,
    }
    struct PoolEdge<'a> {
        edge: &'a ScEdge,
        name: usize,
        faces: (usize, usize),
        end_pieces: usize,
    }
    /// The faces bound so far, in the order they were bound.
    type Bound = Vec<(FaceRef, usize)>;
    let known_faces = known.into_iter().flatten().flat_map(|m| m.values());
    let mut number: HashMap<&ScFace, usize> = HashMap::new();
    let mut faces: Vec<Face> = Vec::new();
    for f in sc_edges.iter().flat_map(|e| [&e.0 .0, &e.0 .1]).chain(known_faces) {
        number.entry(f).or_insert_with(|| {
            let blend = blends.get(&f.1);
            let pool = blend.or_else(|| sketch_curves.get(&f.1)).map_or(&[][..], |v| v.as_slice());
            faces.push(Face {
                face: f,
                in_pool: f.0 == (if blend.is_some() { "blend" } else { "side" }) && pool.contains(&f.2),
                hosts: split_n.get(&(f.1, f.2.clone())).copied().unwrap_or(1),
                outline: reached(f, &meets).len(),
            });
            faces.len() - 1
        });
    }
    let touching: HashSet<(usize, usize)> = touching.iter()
        .filter_map(|(a, b)| Some((*number.get(a)?, *number.get(b)?))).flat_map(|(a, b)| [(a, b), (b, a)]).collect();
    let get = |r: &FaceRef, bound: &Bound| bound.iter().find(|x| x.0 == *r).map(|x| x.1);
    // whether `r` can be `face`: what that binds (nothing where it is bound so already)
    let fits = |r: &FaceRef, face: usize, bound: &Bound, beside: &FaceRef| -> Option<Option<(FaceRef, usize)>> {
        let f = &faces[face];
        if copy_of(r, f.face, copied.contains(beside)) {
            return Some(None);
        }
        if !design_id.get(&r.fid)?.contains(&f.face.1) {
            return None;
        }
        if other(r) {
            return Some(None);
        }
        if let Some(have) = get(r, bound) {
            return (have == face).then_some(None);
        }
        if r.side {
            if !f.in_pool {
                return None;
            }
            let bs = borders.get(r);
            let beside = |x: &FaceRef| bs.is_some_and(|b| b.contains(x));
            if bound.iter().any(|(nb, other)| *other != face && beside(nb) && !touching.contains(&(face, *other))) {
                return None; // SolidWorks says these faces meet; these SolidCraft faces don't
            }
            let sharers = || bound.iter().filter(|(r2, val)| *val == face && r2 != r && r2.side && r2.fid == r.fid);
            if sharers().count() >= f.hosts && !sharers().all(|(x, _)| beside(x)) {
                return None; // other entities have that curve already
            }
            return Some(Some((*r, face)));
        }
        if f.face.0 != "end" {
            return None;
        }
        let other = get(&FaceRef { side: false, fid: r.fid, v: 1u32.wrapping_sub(r.v) }, bound);
        if other.is_some_and(|o| faces[o].face.2 == f.face.2) {
            return None; // start and end are two faces
        }
        Some(Some((*r, face)))
    };
    // edges on a flange's whole end go before those on a numbered piece of it (`F10:end1:…#2`):
    // the walls a cut through the flange's far edge leaves, which SolidCraft numbers as pieces of
    // its end
    static PIECE_OF_END: OnceLock<Regex> = OnceLock::new();
    let piece_of_end = PIECE_OF_END.get_or_init(|| Regex::new(r"^F\d+:end[01](?::[^#|]*)?#\d+$").unwrap());
    let mut names: HashMap<&str, usize> = HashMap::new();
    let numbered: Vec<PoolEdge> = sc_edges.iter().map(|e| {
        let n = names.len();
        PoolEdge {
            edge: e,
            name: *names.entry(e.2.as_str()).or_insert(n),
            faces: (number[&e.0 .0], number[&e.0 .1]),
            end_pieces: split(&e.2).iter().filter(|p| piece_of_end.is_match(p)).count(),
        }
    }).collect();
    // each SolidWorks edge's possible SolidCraft edges, by kind and feature alone
    let pool: Vec<Vec<&PoolEdge>> = sw_edges
        .iter()
        // (an edge SolidWorks gives as one face twice, a cylinder's rim: any edge of that face)
        .map(|e| numbered.iter().filter(|x| can_be(e, &x.edge.0)).collect())
        .collect();

    struct Ctx<'a> {
        solutions: Vec<(Vec<&'a PoolEdge<'a>>, Bound)>,
        work: usize,
        budget: usize,
        edges: usize,
        /// For each edge on copied faces, the first that SolidWorks names as it does.
        alike: Vec<Option<usize>>,
        /// Steps taken (the clock is asked every `STEPS_PER_LOOK`), and whether time was up.
        steps: usize,
        stopped: bool,
        late: &'a dyn Fn() -> bool,
    }
    /// An edge that can be taken, and the faces that binds.
    type Opt<'a> = (&'a PoolEdge<'a>, [Option<(FaceRef, usize)>; 2]);
    let matches = |work: &mut usize, i: usize, bound: &mut Bound, used: &[(usize, usize)]| -> Vec<Opt> {
        let (a, b) = sw_edges[i];
        let mut out: Vec<((usize, usize), usize, Opt)> = Vec::new();
        for &e in &pool[i] {
            *work += 1;
            for (f1, f2) in [e.faces, (e.faces.1, e.faces.0)] {
                let Some(b1) = fits(&a, f1, bound, &b) else { continue };
                let b2 = if a == b && !copied.contains(&a) {
                    // SolidWorks gives one face for it (a cylinder's rim between its end and its
                    // side): an edge of that face, the other face left open
                    None
                } else {
                    let n = bound.len();
                    bound.extend(b1);
                    let b2 = fits(&b, f2, bound, &a);
                    bound.truncate(n);
                    let Some(b2) = b2 else { continue };
                    b2
                };
                let mut twin = 0;
                if used.iter().any(|u| u.1 == e.name) {
                    if distinct {
                        continue; // (each SolidWorks edge its own: a solid's bends)
                    }
                    // (what shares a curve is not known for another feature's side)
                    let open = other(&a) || other(&b);
                    // an edge already taken: only by an entity sharing its curve with a neighbour
                    let shared = [(&a, f1), (&b, f2)].iter().any(|(r, f)| r.side && bound.iter().any(|(r2, v)| r2 != *r && v == f));
                    if !shared && !open {
                        // or by its twin, last: an edge SolidWorks has in pieces, each with the same
                        // two faces, can be whole here
                        if copied.contains(&a) || copied.contains(&b) || !used.iter().any(|&(j, n)| n == e.name && (sw_edges[j] == (a, b) || sw_edges[j] == (b, a))) {
                            continue;
                        }
                        twin = 1;
                    }
                }
                let taken = [b1, b2].iter().flatten().filter(|(_, f)| bound.iter().any(|(_, v)| v == f)).count();
                // (only the order: whether SolidWorks' face is of an outline with as many sides)
                let unlike = [b1, b2].iter().flatten().filter(|(r, f)| outline.get(r).is_some_and(|&(n, whole)| if whole { faces[*f].outline != n } else { faces[*f].outline < n })).count();
                out.push(((twin, taken), unlike, (e, [b1, b2])));
            }
        }
        // faces no other entity has first: sharing a split curve is the exception. Then those of an
        // outline with as many sides: a hole's rim or a slot's on a plate's outline is found wrong
        // only once the outline runs out of edges, after thousands of steps
        out.sort_by_key(|(taken, unlike, o)| (*taken, *unlike, o.0.end_pieces)); // stable
        out.into_iter().map(|o| o.2).collect()
    };
    type Matches<'a, 'b> = &'b dyn Fn(&mut usize, usize, &mut Bound, &[(usize, usize)]) -> Vec<Opt<'a>>;
    fn walk<'a>(ctx: &mut Ctx<'a>, left: &[usize], bound: &mut Bound, used: &mut Vec<(usize, usize)>, picked: &mut Vec<(usize, &'a PoolEdge<'a>)>, matches: Matches<'a, '_>) {
        ctx.steps += 1;
        if ctx.steps % STEPS_PER_LOOK == 0 {
            ctx.stopped |= (ctx.late)();
        }
        if ctx.stopped || ctx.solutions.len() >= MAX_SOLUTIONS || ctx.work > ctx.budget {
            return;
        }
        if left.is_empty() {
            let found = (0..ctx.edges).filter_map(|i| picked.iter().find(|p| p.0 == i).map(|p| p.1)).collect();
            ctx.solutions.push((found, bound.clone()));
            return;
        }
        let mut best: Option<(usize, Vec<Opt>)> = None;
        for &i in left {
            let opts = matches(&mut ctx.work, i, bound, used);
            if opts.is_empty() {
                return; // this branch can't name that edge
            }
            if best.as_ref().is_none_or(|b| opts.len() < b.1.len()) {
                best = Some((i, opts));
            }
        }
        let (i, mut opts) = best.unwrap();
        // edges SolidWorks names alike, on copied faces: in the body's order, not in every order
        if let Some(last) = picked.iter().filter(|(j, _)| ctx.alike[i].is_some() && ctx.alike[*j] == ctx.alike[i]).map(|(_, e)| e.name).max() {
            opts.retain(|(e, _)| e.name > last);
        }
        let rest: Vec<usize> = left.iter().copied().filter(|j| *j != i).collect();
        for (e, binds) in opts {
            let n = bound.len();
            bound.extend(binds.into_iter().flatten());
            used.push((i, e.name));
            picked.push((i, e));
            walk(ctx, &rest, bound, used, picked, matches);
            picked.pop();
            used.pop();
            bound.truncate(n);
        }
    }
    let alike: Vec<Option<usize>> = sw_edges.iter().map(|e| (copied.contains(&e.0) || copied.contains(&e.1))
        .then(|| sw_edges.iter().position(|x| x == e || (x.1, x.0) == *e)).flatten()).collect();
    let mut ctx = Ctx { solutions: Vec::new(), work: 0, budget, edges: sw_edges.len(), alike, steps: 0, stopped: false, late };
    // restarts: each way of placing the most constrained edge is searched on its own budget
    let every: Vec<usize> = (0..sw_edges.len()).collect();
    let empty = [Amap::new()];
    let starts: &[Amap] = match known {
        Some(k) if !k.is_empty() => k,
        _ => &empty,
    };
    // all the search asks of a start: the faces of these edges' references, of those beside them and
    // of their features' other ends, and what else is on a face an edge could take. Starts that
    // differ in other faces only (an earlier fillet's, elsewhere) are one search: where that found
    // nothing it isn't run again
    let asked: HashSet<FaceRef> = sw_edges.iter().flat_map(|e| [e.0, e.1])
        .flat_map(|r| borders.get(&r).into_iter().flatten().copied().chain([r, FaceRef { side: false, fid: r.fid, v: 1u32.wrapping_sub(r.v) }])).collect();
    let taken_faces: HashSet<usize> = pool.iter().flatten().flat_map(|e| [e.faces.0, e.faces.1]).collect();
    let mut nothing: HashSet<BTreeSet<(bool, u32, u32, usize)>> = HashSet::new();
    let mut whole = true;
    for k in starts {
        ctx.stopped |= late();
        if ctx.stopped {
            break;
        }
        let same: BTreeSet<_> = k.iter().map(|(r, f)| (r, number[f])).filter(|(r, f)| asked.contains(r) || taken_faces.contains(f))
            .map(|(r, f)| (r.side, r.fid, r.v, f)).collect();
        if nothing.contains(&same) {
            continue;
        }
        let had = ctx.solutions.len();
        let mut bound: Bound = k.iter().map(|(r, f)| (*r, number[f])).collect();
        let firsts: Vec<(usize, Vec<Opt>)> = every.iter().map(|&i| (i, matches(&mut ctx.work, i, &mut bound, &[]))).collect();
        let dead = firsts.iter().filter(|(_, o)| o.is_empty()).count();
        if dead > max_skip || dead == firsts.len() {
            continue;
        }
        let live: Vec<usize> = firsts.iter().filter(|(_, o)| !o.is_empty()).map(|(i, _)| *i).collect();
        let (i0, opts) = firsts.into_iter().filter(|(_, o)| !o.is_empty()).min_by_key(|x| x.1.len()).unwrap();
        let rest: Vec<usize> = live.into_iter().filter(|j| *j != i0).collect();
        for (e, binds) in opts {
            ctx.work = 0;
            let n = bound.len();
            bound.extend(binds.into_iter().flatten());
            walk(&mut ctx, &rest, &mut bound, &mut vec![(i0, e.name)], &mut vec![(i0, e)], &matches);
            bound.truncate(n);
            whole &= ctx.work <= budget;
            if ctx.stopped || ctx.solutions.len() >= MAX_SOLUTIONS {
                break;
            }
        }
        if ctx.solutions.len() == had {
            nothing.insert(same);
        }
    }
    let whole = whole && !ctx.stopped;
    let solutions: Vec<(Vec<(Value, String)>, Amap)> = ctx.solutions.into_iter().map(|(found, bound)| {
        (found.into_iter().map(|e| (e.edge.1.clone(), e.edge.2.clone())).collect(),
         bound.into_iter().map(|(r, f)| (r, faces[f].face.clone())).collect())
    }).collect();
    // the same edges reached by different assignments are one answer, keeping the assignments
    let mut groups: Vec<(BTreeSet<String>, Solution)> = Vec::new();
    for (s, amap) in solutions {
        let key: BTreeSet<String> = s.iter().map(|x| x.1.clone()).collect();
        let g = match groups.iter().position(|g| g.0 == key) {
            Some(i) => i,
            None => {
                groups.push((key, (s, vec![])));
                groups.len() - 1
            }
        };
        if !groups[g].1 .1.contains(&amap) {
            groups[g].1 .1.push(amap);
        }
    }
    let mut out: Vec<Solution> = groups.into_iter().map(|g| g.1).collect();
    out.sort_by_key(|s| std::cmp::Reverse(s.0.len())); // stable
    (out, whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plate (feature 10) with holes (feature 11) and a four sided boss (feature 12) on it.
    fn names(sw_edges: &[Edge], holes: usize) -> (Vec<Solution>, bool, bool) {
        let side = |d, c: String| ("side", d, c);
        let edge = |a: ScFace, b: ScFace| -> ScEdge {
            let name = format!("F{}:{}|F{}:{}", a.1, a.2, b.1, b.2);
            ((a, b), json!([0, 0, 0]), name)
        };
        let mut sc: Vec<ScEdge> = (1..=holes).map(|c| edge(side(4, format!("c{c}")), ("end", 2, "top".into()))).collect();
        sc.extend((1..=4).map(|l| edge(side(6, format!("l{l}")), side(6, format!("l{}", l % 4 + 1)))));
        let design_id = HashMap::from([(10, vec![2]), (11, vec![4]), (12, vec![6])]);
        let curves = HashMap::from([(4, (1..=holes).map(|c| format!("c{c}")).collect()), (6, (1..=4).map(|l| format!("l{l}")).collect())]);
        let blends = HashMap::new();
        let clash = sides_clash(sw_edges, &sc, &design_id, &curves, None, &blends, &[], &sc, false, &|| false);
        let whole = search(sw_edges, &sc, &design_id, &curves, None, &blends, &[], &sc, 0, false, None, BUDGET, &|| false).1;
        (solve(sw_edges, &sc, &design_id, &curves, None, &blends, &[], &sc), clash, whole)
    }

    fn rims_and(boss: &[(u32, u32)], holes: u32) -> Vec<Edge> {
        let side = |fid, v| FaceRef { side: true, fid, v };
        let rims = (1..=holes).map(|v| (side(11, v), FaceRef { side: false, fid: 10, v: 1 }));
        rims.chain(boss.iter().map(|&(a, b)| (side(12, a), side(12, b)))).collect()
    }

    #[test]
    fn sides_that_cannot_meet_are_found_without_trying_every_order_of_the_holes() {
        // three sides of the boss that each meet the other two: no four sided outline has them
        let (found, clash, whole) = names(&rims_and(&[(1, 2), (2, 3), (3, 1)], 8), 8);
        assert!(found.is_empty() && clash);
        assert!(!whole, "the whole search ends by its budget here");
    }

    #[test]
    fn sides_that_can_meet_are_still_named() {
        let (found, clash, _) = names(&rims_and(&[(1, 2), (2, 3)], 3), 3);
        assert!(!clash);
        assert!(!found.is_empty() && found.iter().all(|s| s.0.len() == 5));
    }
}
