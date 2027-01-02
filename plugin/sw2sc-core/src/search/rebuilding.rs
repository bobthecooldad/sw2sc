use super::*;

/// The feature tree as a SolidCraft design whose rebuild matches `reference` (a design with the
/// part's own solid), or None; and how the search went.
pub fn rebuild(feats: &mut Vec<Feature>, reference: &Value, name: &str, ev: &mut dyn Evaluator) -> (Option<Value>, Outcome) {
    rebuild_placed(feats, reference, name, ev, None)
}

/// The feature tree built from what the file records alone: each feature as its record reads, the
/// first of any readings it leaves open, and one SolidCraft can't build left suppressed. No saved
/// solid is read, measured or compared. None where nothing could be written.
pub fn direct(feats: &mut [Feature], name: &str, ev: &mut dyn Evaluator) -> Option<Partial> {
    let mut feats = feats.to_vec();
    let budget = ["SW2SC_BUDGET", "SW2SC_TIME_BUDGET"]
        .iter()
        .find_map(|k| std::env::var(k).ok().and_then(|s| s.parse::<f64>().ok()))
        .unwrap_or(TIME_BUDGET);
    let deadline = ev.now() + budget;
    let until = std::rc::Rc::new(std::cell::Cell::new(deadline));
    let mut timed = Timed { inner: ev, deadline: until.clone(), seen: HashMap::new(), evals: HashMap::new(), built: vec![], unlike: HashSet::new(), hits: 0, misses: 0 };
    let mut ctx = Ctx {
        name: name.into(), feats: &mut feats, planes: HashMap::new(), constraints: true, dimensions_only: false, ev: &mut timed, placing: None, rf: None, deadline: until, last_deadline: deadline, out: Outcome::default(),
        relax_box: false, box_blocked: false, reach: None, unsupported: HashMap::new(), deepest: 0, fails: HashMap::new(),
        reference: Value::Null,
        ref_faces: None, by_surfaces: false,
        ref_planes: None, dead_ends: HashMap::new(), missed: HashMap::new(), ref_edges: Some(vec![]), ref_edge_lengths: Vec::new(),
        solid: false, solid_wanted: false, first_until: deadline, deep_at: deadline, patience: budget,
        unclosed: HashSet::new(), by_curves: HashSet::new(), closed: HashSet::new(), hopeless: None,
        left_out: vec![], left_out_sets: HashMap::new(), instead: None, turns: 0, turning: false, flips: 0, refused: HashSet::new(), refused_until: f64::INFINITY,
        keep_partial: true, best: None,
    };
    partial_tree(&mut ctx)
}

/// `rebuild`, each design compared with the part's solid as `placing` delivers it
/// (`Outcome::checked`).
pub fn rebuild_placed(feats: &mut Vec<Feature>, reference: &Value, name: &str, ev: &mut dyn Evaluator, placing: Option<Placing>) -> (Option<Value>, Outcome) {
    let mut outcome = Outcome::default();
    if !fully_decoded(feats) {
        return (None, outcome);
    }
    let rf = ev.evaluate(reference);
    outcome.reference = rf.clone();
    let Some(rf) = rf.filter(|r| r.volume.is_some_and(|v| v != 0.0) || r.area.is_some_and(|a| a != 0.0)) else {
        return (None, outcome);
    };
    let keep_partial = ev.keep_partial();
    // nothing can match such a reference: no search, but a tree asked for is still built
    let blocked = reference_has_no_volume(feats, reference, &rf).or_else(|| {
        helix_needs_solid_reference(feats, &rf).then_some("helical sweep: verification requires a closed reference solid")
    });
    if let Some(why) = blocked {
        outcome.stuck = Some(why.into());
        outcome.not_compared = Some(why.into());
        if !keep_partial {
            return (None, outcome);
        }
    }
    if std::env::var_os("SW2SC_TRACE").is_some() {
        eprintln!("trace: reference: volume {:?} area {:?} box {:?}..{:?} com {:?}", rf.volume, rf.area, rf.lo, rf.hi, rf.com);
    }
    // `SW2SC_BUDGET` (seconds): a shorter search, for surveying many parts (`SW2SC_TIME_BUDGET`,
    // the Python's name, as well)
    let whole = ["SW2SC_BUDGET", "SW2SC_TIME_BUDGET"]
        .iter()
        .find_map(|k| std::env::var(k).ok().and_then(|s| s.parse::<f64>().ok()))
        .unwrap_or(TIME_BUDGET);
    let budget = if keep_partial { PARTIAL_SEARCH_SHARE * whole } else { whole };
    let partial_until = ev.now() + whole;
    let deadline = ev.now() + budget;
    if let (Some(lo), Some(hi)) = (rf.lo, rf.hi) {
        half_turned_planes(feats, lo, hi);
        prefer_kept_planes(feats, lo, hi);
    }
    let until = std::rc::Rc::new(std::cell::Cell::new(deadline));
    let mut timed = Timed { inner: ev, deadline: until.clone(), seen: HashMap::new(), evals: HashMap::new(), built: vec![], unlike: HashSet::new(), hits: 0, misses: 0 };
    let mut ctx = Ctx {
        name: name.into(), feats, planes: HashMap::new(), constraints: true, dimensions_only: false, ev: &mut timed, placing, rf: Some(rf), deadline: until, last_deadline: if keep_partial { deadline } else { deadline + budget }, out: outcome,
        relax_box: false, box_blocked: false, reach: None, unsupported: HashMap::new(), deepest: 0, fails: HashMap::new(),
        reference: reference.clone(),
        ref_faces: None, by_surfaces: false,
        ref_planes: None, dead_ends: HashMap::new(), missed: HashMap::new(), ref_edges: None, ref_edge_lengths: Vec::new(),
        solid: false, solid_wanted: false, first_until: deadline - 0.6 * budget, deep_at: deadline - budget, patience: 0.1 * budget,
        unclosed: HashSet::new(), by_curves: HashSet::new(), closed: HashSet::new(), hopeless: None,
        left_out: vec![], left_out_sets: HashMap::new(), instead: None, turns: 2, turning: false, flips: MASS_FLIPS, refused: HashSet::new(), refused_until: deadline - 0.5 * budget,
        keep_partial, best: None,
    };
    if blocked.is_some() {
        ctx.deadline.set(partial_until);
        ctx.out.partial = partial_tree(&mut ctx);
        return (None, ctx.out);
    }
    // a part with a surface cut discards pieces the box check can't foresee: the relaxed pass
    // (which admits them) goes first (a body delete alone keeps the usual order: `deletebody`)
    // (and so does a first extrusion wider than the part itself: only a later cut can bring it
    // back inside the part's box, so no way of the features before that cut passes the box check)
    let relax_first = ctx.feats.iter().any(|f| f.kind == "surfcut") || first_outline_outgrows(ctx.feats, ctx.rf.as_ref());
    let conflicting_extrude = ctx.feats.iter().any(|f| ["boss", "cut"].contains(&f.kind.as_str()) && f.alt_kind.is_some());
    for solid in [false, true] {
        if solid {
            if !ctx.solid_wanted || ctx.out.gave_up.is_some() || ctx.ev.now() > ctx.deadline.get() {
                break;
            }
            ctx.solid = true;
            ctx.out.timed_out = false;

            ctx.box_blocked = false;
        }
        for (constraints, dimensions_only) in [(true, false), (true, true), (false, false)] {
            // Preserve dimensions when geometric relations alone prevent a matching build.
            ctx.constraints = constraints;
            ctx.dimensions_only = dimensions_only;
            ctx.unclosed.clear();
            ctx.closed.clear();
            ctx.hopeless = None;
            if relax_first {
                ctx.relax_box = true;
                let found = search(&mut ctx, false);
                ctx.relax_box = false;
                ctx.box_blocked = false;
                if let Some(d) = found {
                    return (Some(sheet_again(&mut ctx, d)), ctx.out);
                }
            }
                if let Some(d) = search(&mut ctx, conflicting_extrude && !relax_first) {
                return (Some(sheet_again(&mut ctx, d)), ctx.out);
            }
            if ctx.box_blocked && !relax_first && ctx.hopeless.is_none() {
                ctx.relax_box = true;
                let found = search(&mut ctx, false);
                ctx.relax_box = false;
                ctx.box_blocked = false;
                if let Some(d) = found {
                    return (Some(sheet_again(&mut ctx, d)), ctx.out);
                }
            }
        }
    }
    if let Some(d) = turn_to_faces(&mut ctx, budget) {
        return (Some(sheet_again(&mut ctx, d)), ctx.out);
    }
    ctx.out.stuck = stuck_at(&ctx);
    ctx.out.refused = refused_most(&ctx);
    // a round SolidCraft can't build stopped it: the rest of the tree without that round, where
    // nothing else tells it from the part
    let (gave_up, timed_out) = (ctx.out.gave_up.clone(), ctx.out.timed_out);
    while ctx.left_out.len() < MAX_LEFT_OUT && ctx.ev.now() <= ctx.deadline.get() {
        let Some(round) = refused_round(&ctx) else { break };
        ctx.left_out.push(round);
        ctx.out.gave_up = None;
        if let Some(d) = search_again(&mut ctx, relax_first) {
            return (Some(d), ctx.out);
        }
    }
    if let Some(d) = by_kept_planes(&mut ctx, relax_first) {
        return (Some(sheet_again(&mut ctx, d)), ctx.out);
    }
    if let Some(d) = by_surfaces(&mut ctx, relax_first, deadline, budget) {
        return (Some(sheet_again(&mut ctx, d)), ctx.out);
    }
    ctx.out.gave_up = gave_up;
    ctx.out.timed_out |= timed_out;
    if ctx.keep_partial {
        ctx.deadline.set(partial_until);
        ctx.out.partial = partial_tree(&mut ctx);
    }
    (None, ctx.out)
}

/// The features that can be written into a tree at all: those read, and whose sketches are.
pub fn readable(feats: &[Feature]) -> (Vec<Feature>, Vec<(String, String)>) {
    let mut missing: Vec<(String, String)> = Vec::new();
    let mut gone: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    for f in feats {
        let sketch_bad = f.kind == "sketch" && f.sketch.as_ref().is_none_or(|s| s.planes.is_empty() || !s.problems.is_empty());
        let why = if f.kind == "tbd" || (!f.reason.is_empty() && f.kind != "absorbed") {
            Some(if f.reason.is_empty() { "not converted yet".to_string() } else { f.reason.clone() })
        } else if sketch_bad {
            Some("its sketch isn't read whole".to_string())
        } else if f.kind == "import" && f.import_body.is_none() {
            Some("its imported body isn't in the file".to_string())
        } else {
            [f.profile.as_deref(), f.path.as_deref()].into_iter().flatten().find(|p| gone.contains(p))
                .map(|p| format!("it needs {p}, which isn't in the tree"))
        };
        match why {
            Some(why) => {
                gone.insert(f.name.as_str());
                missing.push((f.name.clone(), why));
            }
            None => out.push(f.clone()),
        }
    }
    (out, missing)
}

pub(super) fn suppress(d: &mut Value, names: &[(String, String)]) {
    for g in d["features"].as_array_mut().into_iter().flatten() {
        if names.iter().any(|x| g["name"] == x.0.as_str()) {
            g["suppressed"] = json!(true);
        }
    }
}

/// The pick for a pattern or mirror from what its record says alone: the features it copies,
/// with their directions and spacings, axis and angle, or mirror plane. None where one isn't read.
fn recorded_pick(ctx: &mut Ctx, f: &Feature, at: usize, choices: &Choices, picks: &Picks) -> Option<Value> {
    let built = &ctx.feats[..at];
    let copied = sources(f, built).map(|s| with_originals(&s, built));
    if f.kind == "mirror" {
        let what = if f.cls == "moMirrorSolid_c" { json!("body") } else { json!(copied?) };
        if f.mirror_planes.is_empty() {
            return None;
        }
        let f = f.clone();
        let plane = mirror_planes(ctx, &f, choices, picks).into_iter().next()?;
        return Some(json!([plane, what]));
    }
    let what = copied?;
    let pattern = if f.pattern.get("kind").and_then(Value::as_str) == Some("sketch") {
        let grid = f.pattern.get("grid_sketch").and_then(Value::as_str)?;
        let choice = ctx.planes.get(grid).copied().unwrap_or(0);
        sketch_pattern_candidate(&f.pattern, ctx.feats.iter().find(|x| x.name == grid)?.sketch.as_ref()?, choice)?
    } else {
        recorded_patterns(f).into_iter().next()?
    };
    Some(json!([pattern, what]))
}

/// The faces a draft or shell takes, from its record alone: a draft record names a point on each
/// face; a shell's is the one flat face of the body so far that its record names.
fn recorded_faces(ctx: &mut Ctx, f: &Feature, d: &Value) -> Option<(String, Value)> {
    if f.kind == "draft" {
        let r = f.draft_record.as_ref()?;
        return Some((format!("draft:{}", f.name), json!([r.points, r.origin, r.pull])));
    }
    // (an end face is told by which end it is; side faces of one feature not yet by number)
    let mut named = f.clone();
    (named.end_face, named.end_type) = (f.mirror_face, Some(4));
    let faces = ctx.body_faces(d);
    let [face] = named_end_faces(&named, ctx.feats, d, &faces)[..] else { return None };
    face.get("plane_normal").is_some_and(|n| !n.is_null()).then(|| (format!("shell:{}", f.name), json!([face["point"]])))
}

/// The tree built a feature at a time, each feature that doesn't build left suppressed, from the
/// choices the search got furthest with.
pub(super) fn partial_tree(ctx: &mut Ctx) -> Option<Partial> {
    let (choices, mut picks) = match ctx.best.take() {
        Some(b) => {
            ctx.planes = b.planes;
            ctx.constraints = b.constraints;
            ctx.dimensions_only = b.dimensions_only;
            (b.choices, b.picks)
        }
        None => (Choices::new(), Picks::new()),
    };
    // a round the search had left out is tried again here, on each of its edge sets, so that it
    // is named with its reason if it stays suppressed
    let left: Vec<String> = picks.v.keys().filter_map(|k| k.strip_prefix("leave:").map(String::from)).collect();
    for name in &left {
        picks.v.shift_remove(&format!("leave:{name}"));
        picks.v.shift_remove(name);
    }
    ctx.left_out.clear();
    ctx.out.gave_up = None;
    ctx.hopeless = None;
    ctx.solid_wanted = false;
    ctx.refused_until = f64::INFINITY;
    // (the search's record of which face is which belongs to the last round it made: taken for
    // an earlier round it can leave that one with no edges)
    picks.known = None;
    let mut suppressed: Vec<(String, String)> = Vec::new();
    let mut missing: Vec<(String, String)> = Vec::new();
    let mut short: Vec<String> = Vec::new();
    let order: Vec<String> = ctx.feats.iter().filter(|f| f.kind != "sketch" && f.kind != "absorbed").map(|f| f.name.clone()).collect();
    // whether anything makes a solid so far
    let mut solid = false;
    let mut late = false;
    for name in &order {
        let Some(at) = ctx.feats.iter().position(|f| &f.name == name) else { continue };
        let f = ctx.feats[at].clone();
        if late {
            suppressed.push((name.clone(), "not tried: the time ran out".into()));
            continue;
        }
        let mut d = ctx.raw_design(&choices, &picks, Some(name));
        let mut pending = d.as_object_mut().and_then(|o| o.remove("pending"));
        // an extrusion up to a face or a point ends where its own reference says
        if pending.as_ref().and_then(Value::as_str) == Some(name.as_str()) && matches!(f.kind.as_str(), "boss" | "cut") {
            suppress(&mut d, &suppressed);
            if let Some((key, value)) = recorded_end(ctx, &f, &d) {
                picks = picks.with(&key, value);
                d = ctx.raw_design(&choices, &picks, Some(name));
                pending = d.as_object_mut().and_then(|o| o.remove("pending"));
            }
        }
        if let Some(p) = pending.as_ref().and_then(Value::as_str) {
            // a pattern or mirror is built as its record has it, or not at all
            if p == name && ["pattern", "mirror"].contains(&f.kind.as_str()) {
                if let Some(pick) = recorded_pick(ctx, &f, at, &choices, &picks) {
                    let key = format!("{}:{name}", f.kind);
                    let mut why = String::new();
                    // (rounds among what is repeated: SolidCraft can fail on all copies at once)
                    for rounds in [None, Some("own")] {
                        let mut p2 = picks.with(&key, pick.clone());
                        if let Some(how) = rounds {
                            p2 = p2.with(&format!("rounds:{name}"), json!(how));
                        }
                        let (p2, r) = copies_that_add(ctx, &choices, p2, name);
                        match r {
                            Some(e) if e.errors.is_empty() => {
                                picks = p2;
                                why.clear();
                                break;
                            }
                            Some(e) => why = format!("SolidCraft can't build it: {}", e.errors[0]),
                            None => {
                                why = "not tried: the time ran out".into();
                                late = true;
                                break;
                            }
                        }
                    }
                    if !why.is_empty() {
                        picks = picks.with(&key, pick);
                        suppressed.push((name.clone(), why));
                    }
                    continue;
                }
                missing.push((name.clone(), "what it copies, or how, isn't read".into()));
                ctx.feats.remove(at);
                continue;
            }
            // a draft or shell takes the faces its record names, or stays out
            if p == name && ["draft", "shell"].contains(&f.kind.as_str()) {
                suppress(&mut d, &suppressed);
                if let Some((key, value)) = recorded_faces(ctx, &f, &d) {
                    let next = picks.with(&key, value);
                    let mut built = ctx.design(&choices, &next, Some(name));
                    suppress(&mut built, &suppressed);
                    picks = next;
                    match ctx.ev.evaluate(&built) {
                        Some(e) if e.errors.is_empty() => {}
                        Some(e) => suppressed.push((name.clone(), format!("SolidCraft can't build it: {}", e.errors[0]))),
                        None => {
                            suppressed.push((name.clone(), "not tried: the time ran out".into()));
                            late = true;
                        }
                    }
                    continue;
                }
                missing.push((name.clone(), "the faces it takes aren't read".into()));
                ctx.feats.remove(at);
                continue;
            }
            if p != name || !["fillet", "chamfer"].contains(&f.kind.as_str()) {
                missing.push((name.clone(), "no way to make it was found".into()));
                ctx.feats.remove(at);
                continue;
            }
            // its edges: the first set that builds, else it stays suppressed on the first set
            let known = picks.known.clone();
            load_ref_edges(ctx);
            // (found on the body as built so far, without what already failed)
            suppress(&mut d, &suppressed);
            let mut cands = fillets::candidates(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()), ctx.ref_edges.as_deref().unwrap_or(&[]));
            // (as the search does: an edge it names may be gone before it)
            let less = cands.is_empty();
            if less {
                cands = fillets::candidates_less_one(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()));
            }
            let mut why = if ctx.ev.now() > ctx.deadline.get() { "not tried: the time ran out" } else { "its edges weren't found" }.to_string();
            let mut chosen = None;
            for (edges, amaps) in cands.iter().take(fillets::choice_limit(&f)) {
                let mut p2 = picks.with(name, edges_value(edges));
                p2.known = Some(Rc::new(amaps.clone()));
                let mut d = ctx.design(&choices, &p2, Some(name));
                suppress(&mut d, &suppressed);
                match ctx.ev.evaluate(&d) {
                    Some(e) if e.errors.is_empty() => {
                        chosen = Some(p2);
                        break;
                    }
                    Some(e) => why = format!("SolidCraft can't build it: {}", e.errors[0]),
                    None => {
                        why = "not tried: the time ran out".into();
                        late = true;
                        break;
                    }
                }
            }
            match chosen {
                Some(p2) => {
                    picks = p2;
                    if less {
                        short.push(name.clone());
                    }
                }
                None => {
                    let edges = cands.first().map_or_else(|| json!([]), |c| edges_value(&c.0));
                    picks = picks.with(name, edges);
                    suppressed.push((name.clone(), why));
                }
            }
            continue;
        }
        suppress(&mut d, &suppressed);
        match ctx.ev.evaluate(&d) {
            Some(e) if e.errors.is_empty() => solid |= e.volume.is_some_and(|v| v > 0.0),
            Some(e) => suppressed.push((name.clone(), format!("SolidCraft can't build it: {}", e.errors[0]))),
            None => {
                suppressed.push((name.clone(), "not tried: the time ran out".into()));
                late = true;
            }
        }
    }
    // the whole of it, less what a later pending feature cut off
    let mut design = loop {
        let mut d = ctx.raw_design(&choices, &picks, None);
        let pending = d.as_object_mut().and_then(|o| o.remove("pending"));
        let Some(p) = pending.as_ref().and_then(Value::as_str) else { break d };
        let at = ctx.feats.iter().position(|f| f.name == p)?;
        missing.push((p.to_string(), "no way to make it was found".into()));
        ctx.feats.remove(at);
    };
    suppress(&mut design, &suppressed);
    suppressed.retain(|x| design["features"].as_array().into_iter().flatten().any(|g| g["name"] == x.0.as_str()));
    let _ = solid;
    let written = design["features"].as_array().is_some_and(|f| !f.is_empty());
    written.then_some(Partial { design, suppressed, missing, short })
}

/// The rebuild where nothing else matched, each step going on only from the few ways whose faces
/// lie most on the part's own surfaces: a wrong early step the box and volume let through is
/// otherwise never come back to. It has time of its own past the search's (`deadline`), except
/// where the host can't overrun (`Evaluator::may_overrun`): in the plugin, where an evaluation
/// takes much longer, that ran parts past the host's limit, and they came in as nothing rather
/// than as their solid.
pub(super) fn by_surfaces(ctx: &mut Ctx, relax_first: bool, deadline: f64, budget: f64) -> Option<Value> {
    let until = if ctx.ev.may_overrun() && !ctx.keep_partial { ctx.ev.now() + 0.5 * budget } else { deadline };
    if ctx.ev.now() > until {
        return None;
    }
    ctx.deadline.set(until);
    ctx.last_deadline = until;
    ctx.first_until = until;
    ctx.refused_until = until;
    ctx.by_surfaces = true;
    ctx.left_out.clear();
    ctx.out.gave_up = None;
    ctx.hopeless = None;
    if std::env::var_os("SW2SC_TRACE").is_some() {
        eprintln!("trace: ways ranked by the part's surfaces");
    }
    let found = search_again(ctx, relax_first);
    ctx.by_surfaces = false;
    found
}

/// The ways of constraining the sketches tried once more, after what they are tried with changed.
pub(super) fn search_again(ctx: &mut Ctx, relax_first: bool) -> Option<Value> {
    ctx.solid = false;
    ctx.solid_wanted = false;
    ctx.dead_ends.clear();
    ctx.deepest = 0;
    ctx.deep_at = ctx.ev.now();
    for (constraints, dimensions_only) in [(true, false), (true, true), (false, false)] {
        ctx.constraints = constraints;
        ctx.dimensions_only = dimensions_only;
        ctx.unclosed.clear();
        ctx.closed.clear();
        ctx.hopeless = None;
        // (with the box check first, then without it where that check stopped something, as above)
        ctx.box_blocked = false;
        for relaxed in if relax_first { &[true][..] } else { &[false, true] } {
            if *relaxed && !relax_first && (!ctx.box_blocked || ctx.hopeless.is_some()) {
                break;
            }
            ctx.relax_box = *relaxed;
            let found = search(ctx, false);
            ctx.relax_box = false;
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

/// The rebuild with each sketch placed by the transform it keeps (`Sketch::kept_plane`), where no
/// other way matched. Tried from the start, those planes are one more choice for every sketch, and
/// searches that matched in seconds ran out of time.
pub(super) fn by_kept_planes(ctx: &mut Ctx, relax_first: bool) -> Option<Value> {
    let new = |f: &Feature| f.sketch.as_ref().is_some_and(|sk| sk.kept_plane.is_some_and(|k| !sk.planes.first().is_some_and(|(p, _)| same_frame(p, &k))));
    if ctx.ev.now() > ctx.deadline.get() || !ctx.feats.iter().any(new) {
        return None;
    }
    let mut before = Vec::new();
    for (i, f) in ctx.feats.iter_mut().enumerate() {
        let Some(sk) = f.sketch.as_mut() else { continue };
        let Some(frame) = sk.kept_plane else { continue };
        before.push((i, sk.planes.clone()));
        sk.planes.retain(|(p, _)| !same_frame(p, &frame));
        sk.planes.insert(0, (frame, SKETCH_TRANSFORM.to_string()));
    }
    let gave_up = ctx.out.gave_up.take();
    ctx.left_out.clear();
    let found = search_again(ctx, relax_first);
    if found.is_none() {
        for (i, planes) in before {
            if let Some(sk) = ctx.feats[i].sketch.as_mut() {
                sk.planes = planes;
            }
        }
        ctx.out.gave_up = gave_up;
    }
    found
}

/// A point on each of the flat faces square to the sketch of `f` that lie farthest from its
/// plane, one on either side, among those of the body built before step `i`.
pub(super) fn far_faces(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, picks: &Picks, f: &Feature) -> Vec<Value> {
    let Some(sk) = ctx.by_fname(f.profile.as_deref().unwrap_or("")).cloned() else { return vec![] };
    let Some((n, t)) = sk.sketch.as_ref().and_then(|s| {
        let k = ctx.planes.get(&sk.name).copied().unwrap_or(0).min(s.planes.len().checked_sub(1)?);
        let ([_, _, n], t) = s.planes[k].0;
        Some((n, t))
    }) else { return vec![] };
    let d0 = design_before(ctx, sh, i, choices, picks);
    let faces = ctx.body_faces(&d0);
    let mut ends: [Option<(f64, Value)>; 2] = [None, None];
    for face in &faces {
        let Some(m) = face.get("plane_normal").filter(|v| !v.is_null()) else { continue };
        if (0..3).map(|k| m[k].as_f64().unwrap_or(0.0) * n[k]).sum::<f64>().abs() < 1.0 - 1e-8 {
            continue;
        }
        let height = (0..3).map(|k| (face["point"][k].as_f64().unwrap_or(0.0) - t[k] * 1000.0) * n[k]).sum::<f64>();
        if height.abs() <= 1e-6 {
            continue;
        }
        let end = &mut ends[usize::from(height < 0.0)];
        if end.as_ref().is_none_or(|e| height.abs() > e.0) {
            *end = Some((height.abs(), face["point"].clone()));
        }
    }
    ends.into_iter().flatten().map(|e| e.1).collect()
}

/// A matching design that ends on a solid copy of the sheet (`on_solid`), that body made sheet
/// metal again where SolidCraft recognises it and it still matches.
pub(super) fn sheet_again(ctx: &mut Ctx, d: Value) -> Value {
    let Some(feats) = d["features"].as_array() else { return d };
    let Some(at) = feats.iter().rposition(|g| g["type"] == "combine" && g["name"].as_str().is_some_and(|n| n.ends_with(" (solid body)"))) else { return d };
    let body = feats[at]["target"].clone();
    if feats[at..].iter().any(|g| g["type"] == "sheet_recognize" && g["body"] == body) {
        return d;
    }
    let mut d2 = d.clone();
    let id = d["next_id"].as_i64().unwrap_or(0).max(feats.iter().filter_map(|g| g["id"].as_i64()).max().unwrap_or(0) + 1);
    let cut = feats[at]["name"].as_str().unwrap_or("").replace(" (solid body)", " (sheet)");
    d2["features"].as_array_mut().unwrap().push(json!({"id": id, "name": cut, "type": "sheet_recognize", "suppressed": false, "body": body}));
    d2["next_id"] = json!(id + 1);
    let r = ctx.ev.evaluate(&d2);
    if std::env::var_os("SW2SC_TRACE").is_some() {
        eprintln!("trace: sheet metal again: volume {:?} errors {:?}", r.as_ref().and_then(|e| e.volume), r.as_ref().map(|e| e.errors.clone()));
    }
    if same(r.as_ref(), ctx.rf.as_ref()) {
        d2
    } else {
        d
    }
}

/// Where the file says an extrusion up to a vertex or surface ends, on the body `d` built so far:
/// the one face its end reference names, or else the one length its end point or plane gives.
/// None where the reference leaves more than one.
fn recorded_end(ctx: &mut Ctx, f: &Feature, d: &Value) -> Option<(String, Value)> {
    if !matches!(f.end_type, Some(3..=5)) {
        return None;
    }
    if f.end_face.is_some() {
        let faces = ctx.body_faces(d);
        if let [face] = named_end_faces(f, ctx.feats, d, &faces)[..] {
            return Some((format!("to:{}", f.name), face["point"].clone()));
        }
    }
    let spans = crate::features::endrefs::target_spans(f, ctx.feats, &ctx.planes);
    let [(_, span)] = spans[..] else { return None };
    Some((format!("span:{}", f.name), json!(span)))
}
