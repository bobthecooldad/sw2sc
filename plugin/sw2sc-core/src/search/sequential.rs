use super::*;

/// Complete designs, built feature by feature (see the Python's `_sequential`).
pub(super) fn sequential(ctx: &mut Ctx, choices: &Choices, sink: &mut Sink) -> bool {
    use std::f64::consts::PI;
    let order: Vec<Feature> = ctx
        .feats
        .iter()
        .filter(|f| {
            [
                "boss", "cut", "revolve", "revcut", "surface_revolve", "surface_offset", "surface_extend", "surface_thicken", "fillet", "chamfer", "hole", "mirror", "thread", "pattern", "dome", "rib", "split", "sweep", "sweepcut", "loft", "loftcut", "shell", "draft", "moveface", "scale",
                "sheetbase", "sheetconvert", "sheettab", "sheetedge", "sheetcorner", "sheetclose", "sheetfold", "surfcut", "deletebody", "thicken", "combine",
            ]
            .contains(&f.kind.as_str())
        })
        .cloned()
        .collect();
    // a through-all boss's depth is unbounded in principle, but it can't add more than its profile
    // swept across the whole part: bound it by the part's extent so the "too small" prune can fire
    // on a body a wrong choice has shrunk. Generous (2x the box diagonal, and depth <= diagonal),
    // so no correct body is pruned. See the Python.
    let ext = ctx.rf.as_ref().and_then(|r| match (r.lo, r.hi) {
        (Some(lo), Some(hi)) => Some(2.0 * ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2)).sqrt()),
        _ => None,
    });
    let most = |f: &Feature, feats: &[Feature]| -> Option<f64> {
        let sk = feats.iter().find(|x| Some(&x.name) == f.profile.as_ref()).and_then(|x| x.sketch.as_ref())?;
        if !(f.kind == "boss" || f.kind == "cut") || design::open_chain_ends(sk).is_some() {
            return None;
        }
        let loop_area = |loops: Vec<(Vec<String>, design::Poly)>| -> f64 { loops.into_iter().map(|(_ids, poly)| {
            let n = poly.len();
            (0..n).map(|i| poly[i].0 * poly[(i + 1) % n].1 - poly[(i + 1) % n].0 * poly[i].1).sum::<f64>().abs() * 0.5e6
        }).sum() };
        // An exterior at a junction can be larger than the ordinary loops.
        let mut area = loop_area(design::loops(sk)).max(loop_area(design::outer_line_loops(sk).unwrap_or_default()));
        if let Some(regions) = &f.regions {
            area = area.max(crate::features::regions::area(sk, regions) * 1e6);
        }
        let p = &sk.points;
        area += sk.arcs.iter().map(|(a, _b, c)| PI * ((p[a].0 - p[c].0).hypot(p[a].1 - p[c].1) * 1000.0).powi(2) / 2.0).sum::<f64>();
        area += sk.circles.iter().map(|(_c, r)| PI * (r * 1000.0).powi(2)).sum::<f64>();
        area += sk.ellipses.iter().map(|(c, m, r)| PI * (p[c].0 - p[m].0).hypot(p[c].1 - p[m].1) * r * 1e6).sum::<f64>();
        // An unread or open profile supplies no upper bound on the extrusion.
        if !area.is_finite() || area <= 0.0 { return None; }
        // (a wall may lie outside its profile, and a drafted side leans out of it)
        if f.thin_mm.is_some() || f.alt_thin_mm.is_some() || f.draft_deg.is_some() {
            return None;
        }
        // (a depth is the whole length only where the extrude ends by it)
        if f.through_all || f.both_ways || !matches!(f.end_type, None | Some(0) | Some(6)) || f.depth_mm.is_none_or(|d| d == 0.0) {
            return ext.map(|e| area * e);
        }
        Some(area * f.depth_mm.unwrap() * 1.05)
    };
    // what the features after each step can still add at most, or none where that isn't known
    let adds: Vec<Option<f64>> = (0..=order.len()).map(|i| (i..order.len()).map(|k| {
        let f = &order[k];
        match f.kind.as_str() {
            "boss" => most(f, ctx.feats),
            "cut" if f.alt_kind.as_deref() == Some("boss") => most(f, ctx.feats),
            "cut" | "hole" | "revcut" | "sweepcut" | "loftcut" | "shell" if f.alt_kind.is_none() || f.alt_kind.as_deref() == Some("cut") => Some(0.0),
            "fillet" | "chamfer" => ext.and_then(|e| rounds_fill(f, e / 2.0)),
            "pattern" | "mirror" => copies_nothing_added(&order, k).then_some(0.0),
            _ => None,
        }
    }).sum()).collect();
    // the same as is likely, with what they can take (`Shared::unlikely`)
    if order.iter().any(|f| f.kind == "fillet" || f.kind == "chamfer") {
        load_ref_edges(ctx);
    }
    let mut lengths: Vec<f64> = ctx.ref_edge_lengths.iter().flatten().copied().filter(|l| l.is_finite() && *l > 0.0).collect();
    lengths.sort_by(|a, b| b.total_cmp(a));
    let each: Vec<(Option<f64>, Option<f64>)> = (0..order.len()).map(|k| {
        let f = &order[k];
        match f.kind.as_str() {
            "boss" => (most(f, ctx.feats), f.alt_kind.is_none().then_some(0.0)),
            "hole" => (Some(0.0), hole_takes(f, ctx.feats)),
            "fillet" | "chamfer" => { let v = round_changes(f, &lengths); (v, v) }
            "cut" if f.alt_kind.as_deref() == Some("boss") => (most(f, ctx.feats), None),
            "cut" | "revcut" | "sweepcut" | "loftcut" | "shell" => (Some(0.0), None),
            "pattern" | "mirror" => (copies_nothing_added(&order, k).then_some(0.0), None),
            _ => (None, None),
        }
    }).collect();
    let likely: Vec<(Option<f64>, Option<f64>)> = (0..=order.len()).map(|i| (each[i..].iter().map(|x| x.0).sum(), each[i..].iter().map(|x| x.1).sum())).collect();
    // a scale changes the solid's size and place: before it, neither the volume bounds nor the
    // part's box say anything about the solid built so far
    let first_scale = order.iter().position(|f| f.kind == "scale").unwrap_or(order.len());
    // whether a cut is still to come after each step: material outside the part's box can still go
    // (a pattern or mirror of the cut before it, or a round on the corners that stick out, also
    // takes it: notches round a ring, the first cut alone and the others a pattern of it)
    let cut_after: Vec<bool> = order
        .iter()
        .map(|f| {
            let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
            ctx.feats[at + 1..].iter().any(|x| {
                ["cut", "hole", "revcut", "sweepcut", "loftcut", "fillet", "chamfer", "draft", "sheetconvert", "deletebody", "thicken", "split", "surfcut", "combine"].contains(&x.kind.as_str())
                    || x.alt_kind.as_deref() == Some("cut")
                    || (["pattern", "mirror"].contains(&x.kind.as_str()) && ctx.feats[..=at].iter().any(|y| ["cut", "hole"].contains(&y.kind.as_str())))
            })
        })
        .collect();
    // whether anything still to come after each step can add material (and so grow the solid's
    // box): cuts, holes, fillets, chamfers and shells never reach past the solid they work on
    // (a pattern copies features: one with nothing before it that adds material but the first
    // solid only copies cuts, holes and rounds, and adds none)
    let adds_kind = |x: &Feature| {
        ["boss", "revolve", "surface_thicken", "sweep", "loft", "mirror", "thread", "dome", "rib", "scale", "draft", "moveface", "import", "thicken", "sheetbase", "sheetconvert", "sheettab", "sheetedge", "sheetclose"]
            .contains(&x.kind.as_str())
            || x.alt_kind.as_deref() == Some("boss")
    };
    let add_after: Vec<bool> = order
        .iter()
        .map(|f| {
            let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
            ctx.feats.iter().enumerate().skip(at + 1).any(|(k, x)| adds_kind(x) || (x.kind == "pattern" && ctx.feats[..k].iter().filter(|y| adds_kind(y)).count() > 1))
        })
        .collect();
    let flat: Vec<bool> = order
        .iter()
        .map(|f| {
            let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
            let before = &ctx.feats[..at];
            before.iter().filter(|x| x.kind == "sheetunfold").count() > before.iter().filter(|x| x.kind == "sheetrefold").count()
        })
        .collect();
    // before a sketched bend the sheet lies flat: outside the folded part's box, and its volume
    // still to change by what the bend takes up
    let fold_after: Vec<bool> = (0..order.len()).map(|i| order[i + 1..].iter().any(|f| f.kind == "sheetfold")).collect();
    let flat: Vec<bool> = flat.iter().zip(&fold_after).map(|(a, b)| *a || *b).collect();
    let takes_only: Vec<bool> = order.iter().map(|f| {
        let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
        only_takes_away(&ctx.feats[at + 1..])
    }).collect();
    let move_after: Vec<bool> = order.iter().map(|f| moved_after(ctx.feats, &f.name)).collect();
    let holes_after: Vec<Option<Vec<Drilled>>> = order.iter().map(|f| {
        let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
        holes_only(&ctx.feats[at + 1..], ctx.feats)
    }).collect();
    let (mut adds, mut likely, mut takes_only, mut holes_after) = (adds, likely, takes_only, holes_after);
    for (k, f) in order.iter().enumerate().filter(|(_, f)| ctx.left_out.iter().any(|x| x.0 == f.name)) {
        // what a round left out would add or take stays missing to the end
        let most = ext.and_then(|e| rounds_fill(f, e / 2.0));
        for i in k + 1..=order.len() {
            adds[i] = adds[i].zip(most).map(|(a, b)| a + b);
            likely[i] = (likely[i].0.zip(each[k].0).map(|(a, b)| a + b), likely[i].1.zip(each[k].1).map(|(a, b)| a + b));
        }
        for i in k..order.len() {
            takes_only[i] = false;
            holes_after[i] = None;
        }
    }
    let shared = Shared { holes_after, flat, order, adds, likely, first_scale, cut_after, add_after, fold_after, takes_only, move_after };
    step(ctx, &shared, 0, choices, &Picks::new(), None, sink)
}

pub(super) struct Shared {
    /// Where only holes follow a step: those holes (`holes_only`).
    pub(super) holes_after: Vec<Option<Vec<Drilled>>>,
    /// Whether the sheet is unfolded at each step (between an unfold and the fold after it).
    pub(super) flat: Vec<bool>,
    pub(super) first_scale: usize,
    /// Whether every feature after each step can only take material away.
    pub(super) takes_only: Vec<bool>,
    pub(super) move_after: Vec<bool>,
    pub(super) cut_after: Vec<bool>,
    pub(super) add_after: Vec<bool>,
    pub(super) fold_after: Vec<bool>,
    pub(super) order: Vec<Feature>,
    pub(super) adds: Vec<Option<f64>>,
    /// What the features from each step on are likely to add and to take at most.
    pub(super) likely: Vec<(Option<f64>, Option<f64>)>,
}

impl Shared {
    /// The part's own numbers for the box check at step i, or none while a scale is still to
    /// come (or, in the second pass, a cut that could trim it).
    pub(super) fn box_rf<'a>(&self, rf: Option<&'a Eval>, i: usize, relax: bool) -> Option<&'a Eval> {
        // (an unfolded sheet lies outside the folded part's box until it is folded again; a
        // split or surface cut still to come may leave pieces outside it for a body delete)
        if self.first_scale != self.order.len()
            || (relax && self.cut_after[i])
            || self.flat[i]
            || self.move_after[i]
            || self.order.get(i + 1..).is_some_and(|r| r.iter().any(|x| ["split", "surfcut"].contains(&x.kind.as_str())))
        {
            None
        } else {
            rf
        }
    }

    /// Whether the volume after step i says nothing of the part's yet: a scale, a fold or a move is
    /// still to come.
    pub(super) fn volume_apart(&self, i: usize) -> bool {
        let at = |v: &[bool]| v.get(i).copied().unwrap_or(false);
        self.first_scale != self.order.len() && i < self.first_scale || at(&self.flat) || at(&self.move_after) || at(&self.fold_after)
    }

    /// Whether the features after step i would have to add or take more than is likely: left for
    /// the second pass, so the search goes back to what is wrong before them, not through every
    /// way of the last ones.
    pub(super) fn unlikely(&self, want: f64, have: f64, i: usize) -> bool {
        let Some((add, take)) = self.likely.get(i + 1) else { return false };
        !self.volume_apart(i) && (add.is_some_and(|a| have + a < want * (1.0 - REL)) || take.is_some_and(|t| have - t > want * (1.0 + REL)))
    }

    /// Can the solid after step i still become the part?
    pub(super) fn reachable(&self, rf: Option<&Eval>, r: &Eval, i: usize) -> bool {
        if self.volume_apart(i) {
            return true;
        }
        let Some(target) = rf.and_then(|x| x.volume).filter(|v| *v != 0.0) else { return true };
        let v = r.volume.unwrap_or(0.0);
        self.adds.get(i + 1).copied().flatten().is_none_or(|a| v + a >= target * (1.0 - REL))
    }
}

/// The paths a curve-driven pattern may run along, each with the spacing (mm) to use on it: each
/// construction line of the path sketch, its copies spread equally from end to end (SolidWorks'
/// equal spacing, where the recorded spacing is not what was used), longest first, then the
/// connected curve chains at the recorded spacing.
pub(super) fn curve_pattern_paths(sk: &crate::features::Sketch, count: f64, spacing: f64) -> Vec<(Vec<String>, f64)> {
    let gaps = count.trunc() - 1.0;
    let length = |n: usize| {
        let (a, b) = sk.lines[n];
        sk.points.get(&a).zip(sk.points.get(&b)).map(|(p, q)| (p.0 - q.0).hypot(p.1 - q.1) * 1000.0)
    };
    let mut even: Vec<(usize, f64)> = sk.construction.iter()
        .filter_map(|&n| (n < sk.lines.len()).then(|| length(n)).flatten().map(|l| (n, l)))
        .filter(|&(_, l)| gaps >= 1.0 && l > 0.0)
        .collect();
    even.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    even.into_iter().map(|(n, l)| (vec![format!("l{}", n + 1)], l / gaps))
        .chain(design::connected_curve_chains(sk).into_iter().map(|c| (c, spacing)))
        .collect()
}

/// Whether a feature after this one moves a body: until then the body lies elsewhere than in the
/// part, and its box says nothing.
pub(super) fn moved_after(feats: &[Feature], name: &str) -> bool {
    let at = feats.iter().position(|x| x.name == name).map_or(0, |k| k + 1);
    feats[at..].iter().any(|x| x.kind == "move")
}

/// Whether these features can only take material away. A fillet or chamfer fills an inside corner,
/// and a pattern or mirror may copy a boss: they may add.
pub(super) fn only_takes_away(rest: &[Feature]) -> bool {
    rest.iter().all(|f| match f.kind.as_str() {
        "sketch" | "absorbed" | "plane" => true,
        "cut" => f.alt_kind.as_deref() != Some("boss"),
        "hole" | "revcut" | "sweepcut" | "loftcut" | "shell" | "surfcut" => true,
        _ => false,
    })
}

/// The most a hole feature can take: the area (mm²) of its circle at its widest, for every point it
/// may be drilled at together, and the ways it may run (its sketch's normal on each plane the
/// sketch may lie on; none given: any way).
pub(super) struct Drilled {
    pub(super) area: f64,
    pub(super) along: Vec<[f64; 3]>,
}

/// These features where they are holes and nothing else that changes the solid.
pub(super) fn holes_only(rest: &[Feature], feats: &[Feature]) -> Option<Vec<Drilled>> {
    let mut out = Vec::new();
    for f in rest {
        match f.kind.as_str() {
            "sketch" | "absorbed" | "plane" => {}
            "hole" => {
                if f.hole.contains_key("slot_length") {
                    return None;
                }
                let wide = ["diameter", "cs_diameter", "cb_diameter"].iter().filter_map(|k| f.hole.get(*k)).map(|v| v.as_f64().filter(|d| d.is_finite() && *d > 0.0))
                    .collect::<Option<Vec<f64>>>()?.into_iter().reduce(f64::max)?;
                let mut along = Vec::new();
                let points = if !f.points3d.is_empty() { f.points3d.len() } else {
                    let sk = feats.iter().find(|x| Some(&x.name) == f.profile.as_ref())?.sketch.as_ref()?;
                    // (its sketch's own points, not those of curves, unless it has no other; and
                    // the origin)
                    let on_curve: HashSet<u32> = sk.lines.iter().flat_map(|l| [l.0, l.1]).chain(sk.arcs.iter().flat_map(|a| [a.0, a.1, a.2])).chain(sk.circles.iter().map(|c| c.0)).collect();
                    let own = sk.points.keys().filter(|q| !on_curve.contains(q) || sk.placed_points.contains(q)).count();
                    // (one on a 3D sketch's point may run square to the face there instead)
                    if !sk.planes.iter().any(|p| p.1.starts_with("a 3D sketch")) {
                        along = sk.planes.iter().map(|(([_, _, n], _), _)| *n).collect();
                    }
                    1 + if own > 1 { own } else { sk.points.len() }
                };
                out.push(Drilled { area: points as f64 * std::f64::consts::PI * (wide / 2.0).powi(2), along });
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Whether a build holds more material than the part and these holes, the only features left, can't
/// take the rest away: none is longer than the build's box is along it, in each of its bodies.
pub(super) fn too_much_for_holes(holes: Option<&[Drilled]>, want: f64, r: &Eval) -> bool {
    let (Some(holes), Some(have), Some(lo), Some(hi)) = (holes, r.volume, r.lo, r.hi) else { return false };
    let size = [0, 1, 2].map(|k| hi[k] - lo[k]);
    let across = size.iter().map(|s| s * s).sum::<f64>().sqrt();
    let most: f64 = holes.iter().map(|h| {
        let long = h.along.iter().map(|n| (0..3).map(|k| n[k].abs() * size[k]).sum::<f64>() / n.iter().map(|c| c * c).sum::<f64>().sqrt())
            .reduce(f64::max).filter(|l| l.is_finite()).unwrap_or(across);
        h.area * long
    }).sum();
    have - most * r.names.len().max(1) as f64 > want * (1.0 + REL)
}

/// The most a fillet or chamfer can add, filling inside corners: none of its edges is longer than
/// a circle round the part, `across` wide, and across an edge it fills no more than half the
/// square on its size (a fillet in a square corner fills 0.21 of it, a chamfer 0.5).
pub(super) fn rounds_fill(f: &Feature, across: f64) -> Option<f64> {
    if f.edges.is_empty() || f.full_round {
        return None;
    }
    let size = round_size(f)?;
    Some(f.edges.len() as f64 * std::f64::consts::PI * across * size * size / 2.0)
}

/// For a fillet of several sizes, which size each of its edges takes (0 the fillet's own, then
/// `variable_radii_mm` in order): that of the part's cylinder of one of those radii nearest the edge.
pub(super) fn sizes_beside(ctx: &mut Ctx, f: &Feature, edges: &[(Value, String)]) -> Option<Vec<usize>> {
    let sizes: Vec<f64> = f.radius_mm.iter().copied().chain(f.variable_radii_mm.iter().map(|r| r.1)).collect();
    if sizes.len() != f.variable_radii_mm.len() + 1 {
        return None;
    }
    let reference = ctx.reference.clone();
    let cylinders: Vec<(f64, [f64; 3], [f64; 3])> = ctx.ev.faces(&reference)?.as_array()?.iter()
        .filter_map(|c| c.get("cylinder").filter(|v| !v.is_null()))
        .filter_map(|cy| Some((cy["radius"].as_f64()?, v3(&cy["origin"]), v3(&cy["axis"]))))
        .collect();
    edges.iter().map(|(at, _)| {
        at.as_array()?;
        let m = v3(at);
        cylinders.iter()
            .filter_map(|&(radius, origin, axis)| {
                let size = sizes.iter().position(|s| (s - radius).abs() < 1e-6)?;
                let d = [0, 1, 2].map(|k| m[k] - origin[k]);
                let along: f64 = (0..3).map(|k| d[k] * axis[k]).sum();
                let off = (0..3).map(|k| (d[k] - along * axis[k]).powi(2)).sum::<f64>().sqrt();
                // (the edge lay outside the round: no nearer its axis than the radius)
                (off > radius * 1.01 && off < radius * 4.0).then_some((off - radius, size))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| x.1)
    }).collect()
}

/// The size a round's or chamfer's record gives it: the largest where it has more than one.
pub(super) fn round_size(f: &Feature) -> Option<f64> {
    let mut sizes: Vec<f64> = f.radius_mm.iter().chain(&f.chamfer_mm2).copied().chain(f.variable_radii_mm.iter().map(|r| r.1)).collect();
    if let (Some(d), Some(a)) = (f.radius_mm, f.chamfer_deg) {
        sizes.push(d * a.to_radians().tan().abs());
    }
    sizes.into_iter().reduce(f64::max).filter(|s| s.is_finite() && *s > 0.0)
}

/// What a fillet or chamfer is likely to add or take at most: its edges as long as the part's
/// longest, each corner a little sharper than square. `lengths`: the part's edges, longest first.
pub(super) fn round_changes(f: &Feature, lengths: &[f64]) -> Option<f64> {
    if f.edges.is_empty() || f.full_round || lengths.is_empty() {
        return None;
    }
    let long: f64 = (0..f.edges.len()).map(|k| lengths[k.min(lengths.len() - 1)]).sum();
    Some(long * round_size(f)?.powi(2) * if f.kind == "fillet" { 0.25 } else { 0.5 })
}

/// What a hole of a recorded depth is likely to take at most: its widest circle, as deep as it is
/// with its tip, at every point it may be drilled at.
pub(super) fn hole_takes(f: &Feature, feats: &[Feature]) -> Option<f64> {
    let area = holes_only(std::slice::from_ref(f), feats)?.first()?.area;
    let size = |k: &str| f.hole.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0);
    Some(area * (size("depth")? + size("diameter")?))
}

/// Whether a pattern or mirror repeats only what takes material away: no boss, and no fillet or
/// chamfer, which may fill a corner.
pub(super) fn copies_nothing_added(order: &[Feature], k: usize) -> bool {
    let takes = |x: &Feature| ["cut", "hole", "revcut", "sweepcut", "loftcut"].contains(&x.kind.as_str()) && x.alt_kind.as_deref() != Some("boss");
    sources(&order[k], &order[..k]).is_some_and(|names| {
        names.iter().all(|n| (0..k).any(|j| order[j].name == *n && (takes(&order[j]) || ["pattern", "mirror"].contains(&order[j].kind.as_str()) && copies_nothing_added(order, j))))
    })
}

/// Whether a build holds less material than the part with nothing left that could add any.
pub(super) fn cannot_grow_back(takes_only: bool, want: f64, have: f64) -> bool {
    takes_only && have < want * (1.0 - REL)
}

/// `ok` at step i, noting when the box check alone stopped a build a later cut could trim.
pub(super) fn ok_at(ctx: &mut Ctx, sh: &Shared, r: &Option<Eval>, i: usize) -> bool {
    let rf = ctx.rf.clone();
    let box_ok = ok(sh.box_rf(rf.as_ref(), i, ctx.relax_box), r);
    // This narrow exception lets the corroborated first extrusion and its
    // matching prefixes reach a later cut without relaxing every candidate.
    let temporary = !box_ok && r.as_ref().is_some_and(|r| {
        r.errors.is_empty() && r.volume.is_some_and(|v| v.is_finite() && v != 0.0)
            && temporary_box_matches_record(ctx.feats, &ctx.planes, &sh.order[i], r, sh.cut_after[i])
    });
    if box_ok || temporary {
        // with only cuts left, a build with less material than the part can't become the part (a
        // wrong choice before its last fillet)
        if let (Some(want), Some(have)) = (rf.as_ref().and_then(|e| e.volume).filter(|v| *v > 0.0), r.as_ref().and_then(|e| e.volume)) {
            if !sh.flat[i] && cannot_grow_back(sh.takes_only[i], want, have) {
                return false;
            }
            // with only holes left, nor can one with far more (a cut before them that took too
            // little): the ways of the holes needn't be tried on it
            if !sh.flat[i] && r.as_ref().is_some_and(|r| too_much_for_holes(sh.holes_after[i].as_deref(), want, r)) {
                return false;
            }
            if !ctx.relax_box && sh.unlikely(want, have, i) {
                ctx.box_blocked = true;
                return false;
            }
        }
        // with nothing left that adds material, a build that falls short of the part's box can't
        // become the part (a boss read as a cut: the part goes on past it)
        if let (Some(rf), Some(r)) = (rf.as_ref(), r.as_ref()) {
            if let (Some(rlo), Some(rhi), Some(lo), Some(hi)) = (rf.lo, rf.hi, r.lo, r.hi) {
                if sh.first_scale == sh.order.len() && !sh.add_after[i] && !sh.flat[i] && !sh.move_after[i] {
                    let tol = REL * (0..3).map(|k| rhi[k] - rlo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0);
                    if (0..3).any(|k| lo[k] > rlo[k] + tol || hi[k] < rhi[k] - tol) {
                        return false;
                    }
                }
            }
        }
        return true;
    }
    if sh.cut_after[i] && ok(None, r) {
        // on the part's box at five sides and a little past it at the sixth: a cut after it trims
        // that side (a tab cut short at its end), so it goes on now rather than in the second pass
        // (which a search with many ways before it never reaches)
        // (a tab: four, as a flange after it may still reach the part's sixth side)
        let need = if sh.order[i].kind == "sheettab" { 4 } else { 5 };
        if sh.box_rf(rf.as_ref(), i, false).is_some() && box_sides_shared(rf.as_ref(), r.as_ref()) >= need && past_one_side(rf.as_ref(), r.as_ref(), 0.1) {
            return true;
        }
        ctx.box_blocked = true;
    }
    false
}

/// Whether a build lies past the part's box at one side only, by at most `most` of the part's size.
pub(super) fn past_one_side(rf: Option<&Eval>, r: Option<&Eval>, most: f64) -> bool {
    let (Some(rf), Some(r)) = (rf, r) else { return false };
    let (Some(rlo), Some(rhi), Some(lo), Some(hi)) = (rf.lo, rf.hi, r.lo, r.hi) else { return false };
    let size = (0..3).map(|k| rhi[k] - rlo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0);
    let tol = REL * size;
    let past: Vec<f64> = (0..3).flat_map(|k| [rlo[k] - lo[k], hi[k] - rhi[k]]).filter(|d| *d > tol).collect();
    past.len() == 1 && past[0] <= most * size
}

/// A partial build that can still become the part: it built, and lies inside the part's box.
pub(super) fn ok(rf: Option<&Eval>, r: &Option<Eval>) -> bool {
    let Some(r) = r else { return false };
    if !r.errors.is_empty() || r.volume.is_none_or(|v| v == 0.0) {
        return false;
    }
    if let (Some(rf), Some(lo), Some(hi)) = (rf, r.lo, r.hi) {
        if let (Some(rlo), Some(rhi)) = (rf.lo, rf.hi) {
            let size = (0..3).map(|k| rhi[k] - rlo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0);
            let tol = REL * size;
            if (0..3).any(|k| lo[k] < rlo[k] - tol || hi[k] > rhi[k] + tol) {
                return false;
            }
        }
    }
    true
}

/// How many of the six sides of a build's box lie on the part's (none for a build that failed).
/// The planes of a design's flat faces (unit normal, distance from the origin in mm), each once.
pub(super) fn flat_planes(ev: &mut dyn Evaluator, d: &Value) -> Vec<([f64; 3], f64)> {
    let mut out: Vec<([f64; 3], f64)> = Vec::new();
    for x in fillets::body_faces(d, ev) {
        let Some(n) = x.get("plane_normal").and_then(Value::as_array) else { continue };
        let n: Vec<f64> = n.iter().filter_map(Value::as_f64).collect();
        let p: Vec<f64> = x.get("point").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
        if n.len() != 3 || p.len() != 3 {
            continue;
        }
        let n = [n[0], n[1], n[2]];
        let pl = (n, n[0] * p[0] + n[1] * p[1] + n[2] * p[2]);
        if !out.iter().any(|q| same_plane(q, &pl)) {
            out.push(pl);
        }
    }
    out
}

pub(super) fn same_plane(a: &([f64; 3], f64), b: &([f64; 3], f64)) -> bool {
    a.0[0] * b.0[0] + a.0[1] * b.0[1] + a.0[2] * b.0[2] > 1.0 - 1e-6 && (a.1 - b.1).abs() < 1e-3
}

/// How many planes of a partial build's flat faces the part's own solid has no face in.
pub(super) fn planes_missed(ctx: &mut Ctx, d: &Value) -> usize {
    let key = d.to_string();
    if let Some(&m) = ctx.missed.get(&key) {
        return m;
    }
    if ctx.ref_planes.is_none() {
        let r = ctx.reference.clone();
        ctx.ref_planes = Some(flat_planes(ctx.ev, &r));
    }
    let mine = flat_planes(ctx.ev, d);
    let theirs = ctx.ref_planes.as_ref().unwrap();
    let m = mine.iter().filter(|p| !theirs.iter().any(|q| same_plane(p, q))).count();
    ctx.missed.insert(key, m);
    m
}

/// Whether two faces lie on one surface: the same flat plane facing the same way, the same
/// cylinder or the same torus.
pub(super) fn same_surface(a: &Value, b: &Value) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() < 1e-2;
    let at = |v: &Value| v3(v);
    if let (Some(n), Some(m)) = (a.get("plane_normal").filter(|v| v.is_array()), b.get("plane_normal").filter(|v| v.is_array())) {
        let (n, m) = (at(n), at(m));
        return dot(&n, &m) > 1.0 - 1e-6 && near(dot(&n, &at(&a["point"])), dot(&m, &at(&b["point"])));
    }
    // (the same line, whichever way its axis is written)
    let on_axis = |p: [f64; 3], q: [f64; 3], axis: [f64; 3]| {
        let d = [0, 1, 2].map(|k| q[k] - p[k]);
        let t = dot(&d, &axis);
        (0..3).all(|k| near(d[k], t * axis[k]))
    };
    for kind in ["cylinder", "torus"] {
        let (Some(x), Some(y)) = (a.get(kind).filter(|v| v.is_object()), b.get(kind).filter(|v| v.is_object())) else { continue };
        let (u, v) = (at(&x["axis"]), at(&y["axis"]));
        if dot(&u, &v).abs() < 1.0 - 1e-6 {
            return false;
        }
        let num = |c: &Value, k: &str| c[k].as_f64().unwrap_or(0.0);
        return if kind == "cylinder" {
            near(num(x, "radius"), num(y, "radius")) && on_axis(at(&x["origin"]), at(&y["origin"]), u)
        } else {
            let (c, d) = (at(&x["center"]), at(&y["center"]));
            (0..3).all(|k| near(c[k], d[k])) && near(num(x, "major"), num(y, "major")) && near(num(x, "minor"), num(y, "minor"))
        };
    }
    false
}

/// The area (mm2) of a partial build's flat, cylindrical and round faces on surfaces the part's own
/// solid doesn't have, then (negated) that of its faces on surfaces it does: the less, the likelier
/// the part was made that way (a later feature trims faces, and seldom makes one on a new surface
/// where the part has none). Most for a build with no faces.
pub(super) fn surfaces_off(ctx: &mut Ctx, d: &Value) -> (i64, i64) {
    if ctx.ref_faces.is_none() {
        let r = ctx.reference.clone();
        ctx.ref_faces = Some(fillets::body_faces(&r, ctx.ev));
    }
    let mine = fillets::body_faces(d, ctx.ev);
    if mine.is_empty() {
        return (i64::MAX, 0);
    }
    let theirs = ctx.ref_faces.as_deref().unwrap_or(&[]);
    let (mut off, mut on) = (0.0, 0.0);
    for f in &mine {
        let area = f["area"].as_f64().unwrap_or(0.0);
        if theirs.iter().any(|g| same_surface(f, g)) { on += area } else { off += area }
    }
    (off.round() as i64, -(on.round() as i64))
}

/// A chamfer's edge sets, checked against the chamfers' own faces in the part's solid. Edges that
/// fit this chamfer's faces are added to each set that has room, and an edge that fits a later
/// chamfer's faces (and none of this one's) may be taken out: SolidWorks can keep naming an edge
/// that was since given to another chamfer. Those that could have made more of this one's faces go
/// first, then those with fewer of a later one's edges, then those with more edges, then those
/// with fewer edges that made no face (a face may be gone since). The faces are flat ones on straight
/// edges and cones on round ones.
pub(super) fn by_own_faces(ctx: &mut Ctx, d: &Value, f: &Feature, cands: &mut Vec<fillets::Solution>) {
    let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
    let later: Vec<Feature> = ctx.feats[at + 1..].iter().filter(|x| x.kind == "chamfer" && !(x.own_faces.is_empty() && x.own_cones.is_empty())).cloned().collect();
    if f.own_faces.is_empty() && f.own_cones.is_empty() && later.is_empty() {
        return;
    }
    let backs = |f: &Feature| {
        let d1 = f.radius_mm.unwrap_or(0.0);
        [d1, f.chamfer_mm2.unwrap_or_else(|| f.chamfer_deg.map_or(d1, |a| d1 * a.to_radians().tan()))]
    };
    let listed = ctx.ev.edges(d).and_then(|a| a.as_array().cloned()).unwrap_or_default();
    let edges: IndexMap<String, (Value, [f64; 3], [f64; 3])> = listed.iter()
        .filter_map(|e| Some((e["name"].as_str()?.to_string(), (e["mid"].clone(), v3(&e["start"]), v3(&e["end"])))))
        .collect();
    let fits = |g: &Feature, name: &str| edges.get(name).is_some_and(|e| {
        g.own_faces.iter().any(|face| made_by(face, &(e.1, e.2), backs(g))) || g.own_cones.iter().any(|c| cone_made_by(c, &[e.1, v3(&e.0), e.2], backs(g)))
    });
    let own: Vec<&String> = edges.keys().filter(|n| fits(f, n)).collect();
    let claimed: HashSet<&String> = edges.keys().filter(|n| !own.contains(n) && later.iter().any(|g| fits(g, n))).collect();
    // (cones that fit no edge here, cut back since or on a slanted corner, say nothing of the sets)
    if f.own_faces.is_empty() && own.is_empty() && claimed.is_empty() {
        return;
    }
    let names = |s: &fillets::Solution| s.0.iter().map(|e| e.1.clone()).collect::<std::collections::BTreeSet<String>>();
    let count = f.edges.len();
    let mut more: Vec<fillets::Solution> = Vec::new();
    let alone: (Vec<(Value, String)>, Vec<Amap>) = (vec![], vec![]);
    for c in cands.iter().chain(std::iter::once(&alone)) {
        let mut set: Vec<(Value, String)> = c.0.iter().filter(|e| !claimed.contains(&e.1)).cloned().collect();
        for n in &own {
            if !set.iter().any(|e| &e.1 == *n) {
                set.push((edges[*n].0.clone(), (*n).clone()));
            }
        }
        let s = (set, c.1.clone());
        let n = names(&s).len();
        if n > 0 && n <= count && !cands.iter().chain(&more).any(|o| names(o) == names(&s)) {
            more.push(s);
        }
    }
    // a face of this chamfer that no edge here could have made it on: none at all means an earlier
    // step left the edges gone (not held to in the last pass, which ranks steps by surfaces)
    // (a face a later step trimmed may reach no setback from its edge: looked for loosely here)
    let near = |e: &(Value, [f64; 3], [f64; 3])| f.own_faces.iter().any(|face| near_edge(face, &(e.1, e.2), 3.0 * backs(f)[0].max(backs(f)[1])));
    if !f.own_faces.is_empty() && !edges.values().any(near) && !ctx.by_surfaces {
        cands.clear();
        return;
    }
    cands.extend(more);
    cands.sort_by_cached_key(|s| {
        let set = names(s);
        let lines: Vec<_> = set.iter().filter_map(|n| edges.get(n)).map(|e| (e.1, e.2)).collect();
        let rings: Vec<_> = set.iter().filter_map(|n| edges.get(n)).map(|e| [e.1, v3(&e.0), e.2]).collect();
        let back = backs(f);
        let lost = f.own_faces.iter().filter(|face| !lines.iter().any(|l| made_by(face, l, back))).count()
            + f.own_cones.iter().filter(|c| !rings.iter().any(|e| cone_made_by(c, e, back))).count();
        let taken = set.iter().filter(|n| claimed.contains(n)).count();
        let idle = set.iter().filter(|n| !own.contains(n)).count();
        (lost, taken, std::cmp::Reverse(set.len().min(count)), idle)
    }); // stable
    if std::env::var_os("SW2SC_TRACE").is_some() {
        eprintln!("trace: {}: {} own faces, edges that fit them {own:?}, later chamfers' {claimed:?}; first sets {:?}", f.name, f.own_faces.len() + f.own_cones.len(),
            cands.iter().take(3).map(|c| c.0.iter().map(|e| &e.1).collect::<Vec<_>>()).collect::<Vec<_>>());
    }
}

/// Whether a built face lies in the plane of one of the part's faces.
pub(super) fn on_plane(built: &Value, face: &crate::features::OwnFace) -> bool {
    built["plane_normal"].is_array() && {
        let n = v3(&built["plane_normal"]);
        dot(&n, &face.1).abs() > 1.0 - 1e-6 && dot(&[0, 1, 2].map(|i| v3(&built["point"])[i] - face.0[i]), &face.1).abs() < 1e-2
    }
}

/// Whether chamfering the straight edge from `ends.0` to `ends.1`, set back by `back`, could have
/// left this flat face: the edge runs along the face's plane, just off it, and no corner of the
/// face is further from the edge than the setback, with one that far.
pub(super) fn made_by(face: &crate::features::OwnFace, ends: &([f64; 3], [f64; 3]), back: [f64; 2]) -> bool {
    near_edge(face, ends, back[0].max(back[1])) && back.iter().any(|d| (furthest(face, ends) - d).abs() < 0.01)
}

/// Whether chamfering the round edge through `on` (its start, middle and end), set back by `back`,
/// could have left this cone: the edge goes round the cone's axis, just off the cone, one setback
/// from the circle the cone is given at, which is where the chamfer ends on one of its two faces.
pub(super) fn cone_made_by(cone: &crate::features::OwnCone, on: &[[f64; 3]; 3], back: [f64; 2]) -> bool {
    const TOL: f64 = 0.01;
    let (p, axis, radius, sine) = cone;
    // (distance from the axis, distance along it)
    let place = |q: &[f64; 3]| {
        let w = [0, 1, 2].map(|i| q[i] - p[i]);
        let t = dot(&w, axis);
        ((dot(&w, &w) - t * t).max(0.0).sqrt(), t)
    };
    let (r, t) = place(&on[1]);
    if r < TOL || [&on[0], &on[2]].iter().any(|q| (place(q).0 - r).abs() > 1e-3 || (place(q).1 - t).abs() > 1e-3) {
        return false;
    }
    let off = ((r - radius) * (1.0 - sine * sine).max(0.0).sqrt() - t * sine).abs();
    let far = (r - radius).hypot(t);
    off > TOL && off < back[0].max(back[1]) - TOL && back.iter().any(|d| (far - d).abs() < TOL)
}

/// How far the furthest corner of a face is from the line of an edge.
pub(super) fn furthest(face: &crate::features::OwnFace, ends: &([f64; 3], [f64; 3])) -> f64 {
    let sub = |a: &[f64; 3], b: &[f64; 3]| [0, 1, 2].map(|i| a[i] - b[i]);
    let along = sub(&ends.1, &ends.0);
    let u = along.map(|x| x / dot(&along, &along).sqrt());
    face.2.iter().map(|c| {
        let r = sub(c, &ends.0);
        (dot(&r, &r) - dot(&r, &u).powi(2)).max(0.0).sqrt()
    }).fold(0.0, f64::max)
}

/// Whether a straight edge runs along a face's plane, just off it, with all the face's corners
/// within `reach` of it and some of the face beside it.
pub(super) fn near_edge(face: &crate::features::OwnFace, ends: &([f64; 3], [f64; 3]), reach: f64) -> bool {
    const TOL: f64 = 0.01;
    let (p, n, corners) = face;
    let sub = |a: &[f64; 3], b: &[f64; 3]| [0, 1, 2].map(|i| a[i] - b[i]);
    let (a, b) = ends;
    let along = sub(b, a);
    let len = dot(&along, &along).sqrt();
    if len < 1e-6 || corners.is_empty() {
        return false;
    }
    let u = along.map(|x| x / len);
    let off = dot(&sub(a, p), n).abs();
    if dot(&u, n).abs() > 1e-5 || off < TOL || off > reach - TOL {
        return false;
    }
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    for c in corners {
        let t = dot(&sub(c, a), &u);
        (lo, hi) = (lo.min(t), hi.max(t));
    }
    furthest(face, ends) < reach + TOL && hi > TOL && lo < len - TOL
}

/// The names of the edges whose chamfer lies on the part's surfaces only the other way round
/// (SolidCraft takes one direction for a whole feature, SolidWorks' goes with each edge's own
/// faces): each edge chamfered alone both ways. None where one way does for all of them.
pub(super) fn mixed_flips(ctx: &mut Ctx, choices: &Choices, picks: &Picks, f: &Feature, edges: &[(Value, String)], amaps: &Rc<Vec<Amap>>) -> Option<Value> {
    let ways = ways_for(f, 1e-6);
    if f.kind != "chamfer" || !ways.iter().any(|w| w.0) {
        return None;
    }
    let angled = ways[0].1;
    let mut seen: Vec<&str> = Vec::new();
    let mut other: Vec<&str> = Vec::new();
    for e in edges {
        if seen.contains(&e.1.as_str()) {
            continue;
        }
        seen.push(&e.1);
        if seen.len() > 24 || ctx.late() {
            return None;
        }
        let [kept, turned] = [false, true].map(|flip| {
            let mut p = picks
                .with(&f.name, edges_value(std::slice::from_ref(e)))
                .with(&format!("flip:{}", f.name), json!(flip))
                .with(&format!("nochain:{}", f.name), json!(true));
            if angled {
                p = p.with(&format!("angled:{}", f.name), json!(true));
            }
            p.known = Some(amaps.clone());
            let (d, r) = ctx.prefix(choices, &p, &f.name);
            r.filter(|r| r.errors.is_empty()).map(|_| surfaces_off(ctx, &d))
        });
        if turned.is_some_and(|t| kept.is_none_or(|k| t < k)) {
            other.push(&e.1);
        }
    }
    if std::env::var_os("SW2SC_TRACE").is_some() {
        eprintln!("trace: {}: {} of {} edges the other way round", f.name, other.len(), seen.len());
    }
    (!other.is_empty() && other.len() < seen.len()).then(|| json!(other))
}

/// How many of a sketch's circles and arcs, on `plane`, lie about the axis of a cylinder of the same
/// radius among `faces`.
pub(super) fn on_rounds(sk: &Sketch, plane: &crate::features::Frame, faces: &[Value]) -> usize {
    let ([x, y, n], t) = *plane;
    let circles = sk.circles.iter().enumerate().filter(|(i, _)| !sk.construction_circles.contains(i))
        .filter_map(|(_, &(c, r))| Some((*sk.points.get(&c)?, r)));
    let arcs = sk.arcs.iter().enumerate().filter(|(i, _)| !sk.construction_arcs.contains(i) && !sk.arc_construction.contains(i))
        .filter_map(|(_, &(a, _, c))| {
            let (p, q) = (sk.points.get(&a)?, *sk.points.get(&c)?);
            Some((q, (p.0 - q.0).hypot(p.1 - q.1)))
        });
    circles.chain(arcs).filter(|&(c, r)| {
        let centre = [0, 1, 2].map(|i| (t[i] + c.0 * x[i] + c.1 * y[i]) * 1000.0);
        faces.iter().any(|f| {
            let cyl = &f["cylinder"];
            if !cyl.is_object() || (cyl["radius"].as_f64().unwrap_or(0.0) - r * 1000.0).abs() > 0.01 {
                return false;
            }
            let (axis, o) = (v3(&cyl["axis"]), v3(&cyl["origin"]));
            let d = [0, 1, 2].map(|i| centre[i] - o[i]);
            let along = dot(&d, &axis);
            dot(&axis, &n).abs() > 1.0 - 1e-6 && (dot(&d, &d) - along * along).max(0.0).sqrt() < 0.01
        })
    }).count()
}

/// How many of the ways of a step are gone on from when they are ranked by the part's surfaces.
pub(super) const BY_SURFACES_WAYS: usize = 3;

/// How much longer (mm) the edges of a partial build are that aren't on edges of the part's own
/// solid than those that are: the less, the more of it the part still has.
pub(super) fn edges_off(ctx: &mut Ctx, d: &Value) -> i64 {
    load_ref_edges(ctx);
    let mine = ctx.ev.edges(d).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    if mine.is_empty() {
        return i64::MAX;
    }
    let edges = ctx.ref_edges.as_deref().unwrap_or(&[]);
    let sum: f64 = mine
        .iter()
        .map(|e| {
            let len = e["length"].as_f64().unwrap_or(0.0);
            len - 2.0 * on_edges(&(v3(&e["start"]), v3(&e["end"]), v3(&e["mid"])), len, edges)
        })
        .sum();
    sum.round() as i64
}

/// One way of a boss or cut: its thin side, its open chain's side, the arcs the long way round, the
/// face it goes up to, its operation, its direction, its span, its start and the loops left out.
pub(super) type Attempt = (Option<&'static str>, Option<f64>, Option<Vec<usize>>, Option<Value>, Option<&'static str>, &'static str, Option<f64>, Option<f64>, Option<Vec<String>>);

/// The ways of a cut with nothing chosen but its direction and, at most the sheet's thickness `t`
/// off its plane, its start: put first, those whose build leaves more edges the part has
/// (`edges_off`) before the others, in the order given where they leave as much. The order given
/// stays where none leaves more than the build before it, up to `prev`, has: a window whose corners
/// are rounded and whose sides get tabs later has none of its edges yet, and cut through one wall
/// looks better than through both.
pub(super) fn by_edges(ctx: &mut Ctx, f: &Feature, prev: &str, choices: &Choices, picks: &Picks, attempts: &mut Vec<Attempt>, t: f64) {
    let Some((_, _, long0, ..)) = attempts.first().cloned() else { return };
    let plain = |a: &Attempt| a.2 == long0 && a.3.is_none() && a.4.is_none() && a.6.is_none() && a.7.is_none_or(|s| s.abs() < t + 0.01) && a.8.is_none();
    let given = attempts.clone();
    let (d0, _) = ctx.prefix(choices, picks, prev);
    let before = edges_off(ctx, &d0);
    let (tried, rest): (Vec<Attempt>, Vec<Attempt>) = attempts.drain(..).partition(plain);
    // a depth the file keeps though the cut goes through all (its end changed since): the ways
    // through all too, where one leaves more of the part's edges than every one that deep
    // (and one through all only because the file shows no depth for it: ended where the part has
    // edges along its sketch's lines, the four heights with most of them, from its plane and from
    // the sheet's other side, as a cut from the plane alone can leave the sheet itself whole)
    let through: Vec<Attempt> = if f.through_all {
        let mut levels = levels_along(ctx, f).0;
        levels.retain(|l| l.0.abs() > t + 0.01 && l.1 > 5.0);
        levels.sort_by(|a, b| b.1.total_cmp(&a.1));
        let way = |h: f64| if h > 0.0 { "positive" } else { "negative" };
        let deep = |h: f64, from: f64| Some(((h - from).abs() * 1e6).round() / 1e6);
        levels
            .iter()
            .take(4)
            .flat_map(|l| {
                let back = -l.0.signum() * t;
                [(None, 0.0), (Some(back), back)].map(|(start, from)| (given[0].0, given[0].1, long0.clone(), None, None, way(l.0), deep(l.0, from), start, None))
            })
            .collect()
    } else { tried.iter().filter(|a| a.7.is_none()).map(|a| (a.0, a.1, a.2.clone(), Some(json!("all")), a.4, a.5, a.6, a.7, None)).collect() };
    let mut ranked: Vec<(i64, Attempt)> = Vec::new();
    let mut deep = i64::MAX;
    for a in tried.into_iter().chain(through) {
        let mut c2 = choices.clone();
        c2.insert(f.name.clone(), json!([a.5, Value::Null]));
        let mut p = picks.clone();
        if let Some(all) = &a.3 {
            p = p.with(&format!("to:{}", f.name), all.clone());
        }
        if let Some(sp) = a.6 {
            p = p.with(&format!("span:{}", f.name), json!(sp));
        }
        if let Some(st) = a.7 {
            p = p.with(&format!("start:{}", f.name), json!(st));
        }
        let (mut d, mut r) = ctx.prefix(&c2, &p, &f.name);
        if let Some(p3) = on_solid(ctx, f, &p, &r) {
            (d, r) = ctx.prefix(&c2, &p3, &f.name);
        }
        let off = if r.is_some_and(|e| e.errors.is_empty()) { edges_off(ctx, &d) } else { i64::MAX };
        if std::env::var_os("SW2SC_TRACE").is_some() && off < i64::MAX {
            eprintln!("trace: {}: {} from {:?}{}: {off} mm of edges off the part", f.name, a.5, a.7, a.6.map_or(if a.3.is_some() { " through all".to_string() } else { String::new() }, |s| format!(" {s} deep")));
        }
        if a.3.is_none() && a.6.is_none() {
            deep = deep.min(off);
        } else if off >= deep.saturating_sub(5) {
            continue;
        }
        ranked.push((off, a));
    }
    ranked.sort_by_key(|x| x.0); // stable
    if ranked.first().is_none_or(|x| x.0 >= before) {
        *attempts = given;
        return;
    }
    attempts.extend(ranked.into_iter().map(|x| x.1).chain(rest));
}

/// How much of an edge (start, end, middle; mm) lies on edges of the part: of a straight one what
/// straight ones there cover, of another all of it where one has the same middle.
pub(super) fn on_edges(e: &([f64; 3], [f64; 3], [f64; 3]), length: f64, edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> f64 {
    let straight = |e: &([f64; 3], [f64; 3], [f64; 3])| (dist(&e.0, &e.2) + dist(&e.2, &e.1) - dist(&e.0, &e.1)).abs() < 1e-3 && dist(&e.0, &e.1) > 1e-6;
    if !straight(e) {
        return if edges.iter().any(|r| dist(&r.2, &e.2) < 0.05) { length } else { 0.0 };
    }
    let len = dist(&e.0, &e.1);
    let d = [0, 1, 2].map(|i| (e.1[i] - e.0[i]) / len);
    let along = |p: &[f64; 3]| {
        let s = dot(&[0, 1, 2].map(|i| p[i] - e.0[i]), &d);
        (dist(p, &[0, 1, 2].map(|i| e.0[i] + s * d[i])) < 0.05).then_some(s)
    };
    let covered: f64 = edges
        .iter()
        .filter(|r| straight(r))
        .filter_map(|r| Some((along(&r.0)?, along(&r.1)?)))
        .map(|(p, q)| (p.max(q).min(len) - p.min(q).max(0.0)).max(0.0))
        .sum();
    covered.min(len)
}

/// How far a partial build reaches past the part's box, over its six sides together (hundredths
/// of a mm, so that rounding doesn't order two builds).
pub(super) fn reach_past(rf: Option<&Eval>, r: Option<&Eval>) -> i64 {
    let (Some((rlo, rhi)), Some((lo, hi))) = (rf.and_then(|e| Some((e.lo?, e.hi?))), r.and_then(|e| Some((e.lo?, e.hi?)))) else { return i64::MAX };
    let past: f64 = (0..3).map(|k| (rlo[k] - lo[k]).max(0.0) + (hi[k] - rhi[k]).max(0.0)).sum();
    (past * 100.0).round() as i64
}

/// Whether a linear pattern's row, either way it goes, is longer than the body is along it.
pub(super) fn row_outgrows(p: &Value, body: Option<&Eval>) -> bool {
    let Some((lo, hi)) = body.and_then(|e| e.lo.zip(e.hi)) else { return false };
    ["1", "2"].iter().any(|n| {
        let num = |k: &str| p[format!("{k}{n}")].as_str().and_then(|v| v.parse::<f64>().ok());
        let (Some(count), Some(spacing)) = (num("count"), num("spacing")) else { return false };
        let along = |k: usize| p[format!("dir{n}")][k].as_f64().unwrap_or(0.0).abs() * (hi[k] - lo[k]);
        (count - 1.0) * spacing.abs() > (0..3).map(along).sum::<f64>() * (1.0 + REL)
    })
}

pub(super) fn box_sides_shared(rf: Option<&Eval>, r: Option<&Eval>) -> usize {
    let (Some(rf), Some(r)) = (rf, r) else { return 0 };
    let (Some(rlo), Some(rhi), Some(lo), Some(hi)) = (rf.lo, rf.hi, r.lo, r.hi) else { return 0 };
    if !r.errors.is_empty() {
        return 0;
    }
    let tol = REL * (0..3).map(|k| rhi[k] - rlo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0);
    (0..3).map(|k| usize::from((lo[k] - rlo[k]).abs() <= tol) + usize::from((hi[k] - rhi[k]).abs() <= tol)).sum()
}

/// The ways a draft or a move face can have been made, most faces first, found by where its
/// faces end up (see the Python `verify.face_moves`): a draft as [face points, a point of its
/// neutral plane, its pull], a move face as [face points, +1 out / -1 in].
pub fn face_moves(f: &Feature, faces: &[Value], lo: Option<[f64; 3]>, hi: Option<[f64; 3]>) -> Vec<Value> {
    let v3 = |v: &Value| -> [f64; 3] { [0, 1, 2].map(|k| v[k].as_f64().unwrap_or(0.0)) };
    let dot = |a: &[f64; 3], b: &[f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let near = |a: &[f64; 3], b: &[f64; 3]| (0..3).map(|k| (a[k] - b[k]).abs()).fold(0.0, f64::max) < 1e-5;
    let size = match (lo, hi) {
        (Some(l), Some(h)) => (0..3).map(|k| h[k] - l[k]).fold(1.0, f64::max),
        _ => 1000.0,
    };
    let tol = 1e-6 * size + 1e-4;
    let fin = &f.final_planes;
    let faces: Vec<([f64; 3], [f64; 3])> = faces.iter().map(|x| (v3(&x["plane_normal"]), v3(&x["point"]))).collect();
    if f.kind == "draft" {
        let t = f.draft_deg.unwrap_or(0.0).to_radians();
        // (axis, sign, level as round(level, 4)) -> points, in the order first found
        let mut groups: Vec<((usize, i64, i64), f64, Vec<[f64; 3]>)> = Vec::new();
        for (m, q) in &faces {
            for ax in 0..3 {
                if m[ax].abs() > 1e-6 {
                    continue;
                }
                for s in [1i64, -1] {
                    let mut e = [0.0; 3];
                    e[ax] = s as f64;
                    let n = [0, 1, 2].map(|k| m[k] * t.cos() + e[k] * t.sin());
                    for (nn, r) in fin {
                        if !near(nn, &n) {
                            continue;
                        }
                        let h = dot(&n, &[r[0] - q[0], r[1] - q[1], r[2] - q[2]]) / t.sin();
                        let level = q[ax] + s as f64 * h;
                        if let (Some(l), Some(hh)) = (lo, hi) {
                            if !(l[ax] - tol <= level && level <= hh[ax] + tol) {
                                continue;
                            }
                        }
                        let key = (ax, s, (crate::features::py_round(level, 4) * 1e4).round() as i64);
                        let gi = match groups.iter().position(|g| g.0 == key) {
                            Some(gi) => gi,
                            None => {
                                groups.push((key, crate::features::py_round(level, 4), Vec::new()));
                                groups.len() - 1
                            }
                        };
                        if !groups[gi].2.iter().any(|p| near(p, q)) {
                            groups[gi].2.push(*q);
                        }
                    }
                }
            }
        }
        // most faces first; ties in key order (as the Python's sorted dict items)
        groups.sort_by(|a, b| b.2.len().cmp(&a.2.len()).then(a.0.cmp(&b.0)));
        return groups
            .into_iter()
            .map(|((ax, s, _), level, pts)| {
                let mut o = [0.0; 3];
                o[ax] = level;
                let mut pull = [0.0; 3];
                pull[ax] = s as f64;
                json!([pts, o, pull])
            })
            .collect();
    }
    let d = f.move_mm.unwrap_or(0.0);
    let (mut strict, mut loose): (Vec<Vec<[f64; 3]>>, Vec<Vec<[f64; 3]>>) = (vec![vec![], vec![]], vec![vec![], vec![]]);
    for (m, q) in &faces {
        let here = dot(m, q);
        let stays = fin.iter().any(|(nn, r)| near(nn, m) && (dot(nn, r) - here).abs() < tol);
        for (si, sgn) in [1.0, -1.0].into_iter().enumerate() {
            if fin.iter().any(|(nn, r)| near(nn, m) && (dot(nn, r) - here - sgn * d).abs() < tol) {
                loose[si].push(*q);
                if !stays {
                    strict[si].push(*q);
                }
            }
        }
    }
    let mut out: Vec<(Vec<[f64; 3]>, f64, bool)> = Vec::new();
    for (si, sgn) in [1.0, -1.0].into_iter().enumerate() {
        for (pts, st) in [(&strict[si], true), (&loose[si], false)] {
            if !pts.is_empty() && !out.iter().any(|o| &o.0 == pts && o.1 == sgn) {
                out.push((pts.clone(), sgn, st));
            }
        }
    }
    out.sort_by(|a, b| (!a.2).cmp(&!b.2).then(b.0.len().cmp(&a.0.len())));
    out.into_iter().map(|(pts, sgn, _)| json!([pts, sgn as i64])).collect()
}

/// Try a pick for step i: build up to the feature, and go on with it when it is a new solid that
/// can still become the part. Returns true to stop.
#[allow(clippy::too_many_arguments)]
pub(super) fn try_pick(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, p2: Picks, seen: &mut Vec<GeoKey>, reach: bool, sink: &mut Sink) -> bool {
    let f = &sh.order[i];
    let (_d, r) = ctx.prefix(choices, &p2, &f.name.clone());
    go_on(ctx, sh, i, choices, p2, r, seen, reach, sink)
}

/// A cut SolidCraft refused on sheet metal only as sheet metal (across a bend, leaving walls not
/// square to the sheet), a pattern of such cuts, or a fillet (one that rounds an inside corner,
/// adding material): the same
/// way on a solid copy of the body, as SolidWorks cuts the folded part (`solid:` in the design),
/// to try once every way on the sheet has been.
pub(super) fn on_solid(ctx: &mut Ctx, f: &Feature, p: &Picks, r: &Option<Eval>) -> Option<Picks> {
    let key = format!("solid:{}", f.name);
    if !["cut", "fillet", "pattern"].contains(&f.kind.as_str()) || p.get(&key).is_some_and(|v| !v.is_null()) {
        return None;
    }
    let b = r.as_ref()?.errors.iter().find_map(|m| refused_on_sheet(m))?;
    if !ctx.solid {
        ctx.solid_wanted = true;
        return None;
    }
    Some(p.with(&key, json!(b)))
}

#[cfg(test)]
mod tests {
    use super::cone_made_by;

    /// A whole circle about Z as SolidCraft lists an edge: start, middle and end.
    fn ring(r: f64, z: f64) -> [[f64; 3]; 3] {
        [[r, 0.0, z], [-r, 0.0, z], [r, 0.0, z]]
    }

    #[test]
    fn a_cone_is_made_on_the_round_edge_beside_it_only() {
        // a tube of radii 3 and 6, 10 high, its outer rims and its top bore rim chamfered by 1
        let edges = [ring(6.0, 10.0), ring(6.0, 0.0), ring(3.0, 10.0), ring(3.0, 0.0)];
        let half = 0.5f64.sqrt();
        let cones = [
            ([0.0, 0.0, 10.0], [0.0, 0.0, -1.0], 5.0, half),
            ([0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 6.0, half),
            ([0.0, 0.0, 9.0], [0.0, 0.0, 1.0], 3.0, half),
        ];
        for (i, cone) in cones.iter().enumerate() {
            let on: Vec<usize> = (0..4).filter(|&k| cone_made_by(cone, &edges[k], [1.0, 1.0])).collect();
            assert_eq!(on, [i]);
        }
        assert!(!cone_made_by(&cones[0], &edges[0], [2.0, 2.0]));
        assert!(!cone_made_by(&cones[0], &[[6.0, -1.0, 10.0], [6.0, 0.0, 10.0], [6.0, 1.0, 10.0]], [1.0, 1.0]));
    }
}
