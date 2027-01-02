use super::*;

/// Map profile boundary selectors to the edges of an unshifted offset surface. A SolidCraft edge
/// pick is a world point, so require the corresponding source and target midpoints to coincide;
/// ambiguous or shifted edges stay unread instead of being guessed from edge numbering.
fn surface_extend_points(
    all_edges: &[Value], solid: &str, surface: &str, face_curve: &str, boundary_curves: &[String],
) -> Option<Vec<Value>> {
    if boundary_curves.len() != 2 { return None; }
    let has_curve = |name: &str, curve: &str| {
        let suffix = format!(":side:{curve}");
        name.split(['|', '~']).any(|piece| piece.ends_with(&suffix))
    };
    let midpoint = |edge: &Value| -> Option<[f64; 3]> {
        let p = edge.get("mid")?.as_array()?;
        if p.len() != 3 { return None; }
        Some([p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()?])
    };
    let mut out = Vec::with_capacity(2);
    for curve in boundary_curves {
        let suffix = format!(":side:{face_curve}");
        let source: Vec<&Value> = all_edges.iter().filter(|edge| edge["body"].as_str() == Some(solid))
            .filter(|edge| edge["name"].as_str().is_some_and(|name| has_curve(name, face_curve) && has_curve(name, curve)))
            .collect();
        if source.len() != 1 { return None; }
        let point = midpoint(source[0])?;
        let candidates: Vec<&Value> = all_edges.iter().filter(|edge| edge["body"].as_str() == Some(surface))
            .filter(|edge| edge["name"].as_str().is_some_and(|name| name.split(['|', '~']).any(|piece| piece.ends_with(&suffix))))
            .filter(|edge| midpoint(edge).is_some_and(|p| (0..3).all(|k| (p[k] - point[k]).abs() <= 1e-5)))
            .collect();
        if candidates.len() != 1 { return None; }
        out.push(candidates[0]["mid"].clone());
    }
    (out[0] != out[1]).then_some(out)
}

/// A step of the search, once for each solid built so far: different ways to make its cuts often
/// come to the same one, and where no way on from it made the part, none will.
#[allow(clippy::too_many_arguments)]
pub(super) fn step(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, picks: &Picks, vol: Option<f64>, sink: &mut Sink) -> bool {
    let Some(key) = going_on_from(ctx, sh, i, choices, picks, vol) else { return step_on(ctx, sh, i, choices, picks, vol, sink) };
    if ctx.late() {
        return false;
    }
    let mut d = ctx.design(choices, picks, Some(&sh.order[i - 1].name.clone()));
    let mut solid = None;
    if let Some(mut before) = ctx.dead_ends.remove(&key) {
        solid = ctx.ev.edges(&d).map(|e| solid_key(&d, &e));
        for x in before.iter_mut().filter(|_| solid.is_some()) {
            if x.1.is_none() {
                x.1 = ctx.ev.edges(&x.0).map(|e| solid_key(&x.0, &e));
            }
        }
        let known = before.iter().find(|x| x.1.is_some() && x.1 == solid).map(|x| x.2);
        ctx.dead_ends.insert(key.clone(), before);
        if let Some(reach) = known {
            // (as far as the search from it got: what the planes to skip go by)
            ctx.reach = ctx.reach.max(reach);
            return false;
        }
    }
    let before = ctx.reach.take();
    let found = step_on(ctx, sh, i, choices, picks, vol, sink);
    let reach = ctx.reach;
    ctx.reach = before.max(reach);
    // (only a search that ran to its end says so)
    if !found && !ctx.late() {
        if solid.is_some() {
            d = Value::Null;
        }
        ctx.dead_ends.entry(key).or_default().push((d, solid, reach));
    }
    found
}

/// Step `i` again with its profile on each of the other frames the file records for it, none of
/// them used by the features before it. `mark` goes in the picks as `plane_retry:`.
#[allow(clippy::too_many_arguments)]
pub(super) fn retry_planes(ctx: &mut Ctx, sh: &Shared, i: usize, f: &Feature, choices: &Choices, picks: &Picks, vol: Option<f64>, mark: Value, sink: &mut Sink) -> bool {
    let Some(profile) = f.profile.as_ref() else { return false };
    let previous = ctx.planes.get(profile).copied();
    for k in profile_plane_alternatives(ctx.feats, f, &ctx.planes) {
        if ctx.late() { break; }
        ctx.planes.insert(profile.clone(), k);
        let p2 = picks.with(&format!("plane_retry:{}", f.name), mark.clone());
        let found = step(ctx, sh, i, choices, &p2, vol, sink);
        if let Some(old) = previous { ctx.planes.insert(profile.clone(), old); }
        else { ctx.planes.remove(profile); }
        if found { return true; }
    }
    false
}

/// Another of the sketch's recorded planes on which a cut, run the other way from the other end,
/// takes as much as on this one and leaves at least a fifth fewer edges off the part: a sketch
/// mirrored on its face takes the same volume, and only the part's edges tell it apart.
pub(super) fn mirrored_plane(ctx: &mut Ctx, f: &Feature, choices: &Choices, picks: &Picks, vol: Option<f64>, ranked: &[((bool, i64), Attempt, GeoKey)]) -> Option<usize> {
    let others = profile_plane_alternatives(ctx.feats, f, &ctx.planes);
    let before = vol?;
    let mut order: Vec<&((bool, i64), Attempt, GeoKey)> = ranked.iter().collect();
    order.sort_by_key(|x| x.0);
    // (the best of this plane's ways that takes material)
    let (off, a, volume) = order.into_iter().find_map(|(rank, a, _)| {
        let mut c2 = choices.clone();
        c2.insert(f.name.clone(), json!([a.5, a.4]));
        let mut p = picks.clone();
        if let Some(st) = a.7 { p = p.with(&format!("start:{}", f.name), json!(st)); }
        if let Some(sp) = a.6 { p = p.with(&format!("span:{}", f.name), json!(sp)); }
        let volume = ctx.prefix(&c2, &p, &f.name).1.filter(|e| e.errors.is_empty())?.volume?;
        (!extrude_unchanged(before, volume, "cut", None)).then_some((rank.1, a, volume))
    })?;
    let other_way = match a.5 { "positive" => "negative", "negative" => "positive", _ => return None };
    let profile = f.profile.clone()?;
    let mut best: Option<(i64, usize)> = None;
    for k in others {
        if ctx.late() { break; }
        let previous = ctx.planes.insert(profile.clone(), k);
        let mut c2 = choices.clone();
        c2.insert(f.name.clone(), json!([other_way, a.4]));
        let mut p = picks.with(&format!("start:{}", f.name), json!(a.7.map_or(0.0, |s| -s)));
        if let Some(sp) = a.6 { p = p.with(&format!("span:{}", f.name), json!(sp)); }
        let (d, r) = ctx.prefix(&c2, &p, &f.name);
        let same = r.is_some_and(|e| e.errors.is_empty() && e.volume.is_some_and(|v| (v - volume).abs() <= 1e-7 * volume.abs().max(1.0)));
        if same {
            let there = edges_off(ctx, &d);
            if there.saturating_mul(5) <= off.saturating_mul(4) && best.is_none_or(|b| there < b.0) {
                best = Some((there, k));
            }
        }
        match previous { Some(old) => ctx.planes.insert(profile.clone(), old), None => ctx.planes.remove(&profile) };
    }
    best.map(|b| b.1)
}

/// The design up to the feature before step `i`'s: the body its end is looked for on. (With no last
/// feature given, a design has the features still to come in it too, made in a default way: faces
/// that aren't there yet, and a large part built once more for them.)
pub(super) fn design_before(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, picks: &Picks) -> Value {
    let last = last_before(ctx.feats, &sh.order, i);
    ctx.design(choices, picks, last.as_deref())
}

/// The feature before step `i`'s in the file; none where one built already comes after it there and
/// would be left out.
pub(super) fn last_before(feats: &[Feature], order: &[Feature], i: usize) -> Option<String> {
    let place = |name: &str| feats.iter().position(|x| x.name == name);
    let at = place(&order[i].name).filter(|at| *at > 0)?;
    order[..i].iter().all(|x| place(&x.name).is_some_and(|p| p < at)).then(|| feats[at - 1].name.clone())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn step_on(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, picks: &Picks, vol: Option<f64>, sink: &mut Sink) -> bool {
    if ctx.late() {
        return false;
    }
    let at = if i < sh.order.len() { ctx.feats.iter().position(|x| x.name == sh.order[i].name).unwrap_or(0) } else { ctx.feats.len() };
    ctx.reach = Some(ctx.reach.map_or(at, |r| r.max(at)));
    if at > ctx.deepest {
        ctx.deepest = at;
        ctx.further();
    }
    if ctx.keep_partial && ctx.best.as_ref().is_none_or(|b| at > b.at) {
        ctx.best = Some(Best { at, choices: choices.clone(), picks: picks.clone(), planes: ctx.planes.clone(), constraints: ctx.constraints, dimensions_only: ctx.dimensions_only });
    }
    if i == sh.order.len() {
        let d = ctx.design(choices, picks, None);
        return sink(ctx, d);
    }
    let f = sh.order[i].clone();
    let rf = ctx.rf.clone();
    if f.kind == "fillet" && !picks.v.keys().any(|k| k.starts_with("round_revolve:")) {
        if let Some(second) = sh.order.get(i + 1).filter(|g| g.kind == "fillet") {
            let possible = sh.order[..i].iter().filter(|x| matches!(x.kind.as_str(), "revolve" | "revcut"))
                .any(|op| op.profile.as_deref().and_then(|p| ctx.by_fname(p)).and_then(|g| g.sketch.as_ref())
                    .and_then(|sk| crate::round_profiles::revolve_plan(op, sk, &f, second)).is_some());
            if possible {
                let p2 = picks.with(&format!("round_revolve:{}", f.name), json!(second.name));
                let (_, r) = ctx.prefix(choices, &p2, &second.name);
                if ok_at(ctx, sh, &r, i + 1) {
                    if let Some(r) = r {
                        if sh.reachable(ctx.rf.as_ref(), &r, i + 1) &&
                            step(ctx, sh, i + 2, choices, &p2, r.volume, sink) { return true; }
                    }
                }
            }
        }
    }
    // Lettering is taken as a list of its outer loops, which can fill a letter's hole: else as
    // every region of the sketch.
    if matches!(f.kind.as_str(), "boss" | "cut") && f.selected_loops.is_none() && f.regions.is_none() {
        if let Some(profile) = f.profile.as_deref() {
            let tried = format!("letters_tried:{profile}");
            if picks.get(&tried).is_none()
                && ctx.by_fname(profile).and_then(|g| g.sketch.as_ref()).is_some_and(|sk| sk.saved_text_plane.is_some()) {
                let base = picks.with(&tried, json!(true));
                if step(ctx, sh, i, choices, &base, vol, sink) { return true; }
                if ctx.late() { return false; }
                return step(ctx, sh, i, choices, &base.with(&format!("letters:{profile}"), json!("all")), vol, sink);
            }
        }
    }
    // A sketch can bound a region with short pieces of its full circle, or
    // with the concentric circles alone. Keep the recorded reading as a candidate.
    if matches!(f.kind.as_str(), "boss" | "cut") && !f.from_face && f.thin_mm.is_none()
        && f.selected_loops.is_none() && f.regions.is_none() {
        if let Some(profile) = f.profile.as_deref() {
            let tried = format!("tangent_regions_tried:{profile}");
            if picks.get(&tried).is_none() && picks.v.keys().filter(|k| k.starts_with("tangent_region:")).count() < 2
                && ctx.by_fname(profile).and_then(|g| g.sketch.as_ref())
                    .and_then(crate::tangent_regions::tangent_regions).is_some() {
                let base = picks.with(&tried, json!(true));
                for mode in ["outer", "annulus"] {
                    if ctx.late() { return false; }
                    let p2 = base.with(&format!("tangent_region:{profile}"), json!(mode));
                    if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
                }
                return step(ctx, sh, i, choices, &base, vol, sink);
            }
        }
    }
    // Exhaust the existing search for this prefix first. A straight-line union
    // is only an additional, bounded alternative, and still needs the full gate.
    if matches!(f.kind.as_str(), "boss" | "cut") && !f.from_face && f.thin_mm.is_none() {
        if let Some(profile) = f.profile.as_deref() {
            let tried = format!("line_regions_tried:{profile}");
            if picks.get(&tried).is_none() && !picks.v.keys().any(|k| k.starts_with("line_region:"))
                && ctx.feats.iter().filter(|g| g.profile.as_deref() == Some(profile)).count() == 1
                && f.selected_loops.is_none() && f.regions.is_none() {
                if let Some((_, outlines)) = ctx.by_fname(profile).and_then(|g| g.sketch.as_ref()).and_then(crate::line_regions::line_regions) {
                    let base = picks.with(&tried, json!(true));
                    if step(ctx, sh, i, choices, &base, vol, sink) { return true; }
                    for n in 0..outlines.len() {
                        if ctx.late() { break; }
                        let p2 = base.with(&format!("line_region:{profile}"), json!(n));
                        if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
                    }
                    return false;
                }
            }
        }
    }
    // (regions with curves drawn again since, or that end at edges of the body so far, with those
    // drawn in the sketch)
    if let (Some(e), Some(profile)) = (&f.edge_regions, f.profile.as_deref()) {
        let key = format!("edges:{profile}");
        if picks.get(&key).is_none() {
            let edges = if i > 0 {
                let (d, _) = ctx.prefix(choices, picks, &sh.order[i - 1].name);
                ctx.ev.edges(&d).unwrap_or_default()
            } else { Value::Null };
            let on = ctx.planes.get(profile).copied().unwrap_or(0);
            let mut ways = e.0.planes.get(on.min(e.0.planes.len().saturating_sub(1))).map_or(vec![], |p| crate::edge_regions::ways(&e.0, &e.1, &edges, &p.0));
            // a sketch used again takes the edges it took the first time, which the body may no
            // longer have
            let first = profile.rsplit_once('<').filter(|(_, n)| n.ends_with('>')).and_then(|(base, _)| picks.get(&format!("edges:{base}")));
            if let Some(first) = first.cloned() {
                ways.retain(|w| *w != first);
                ways.insert(0, first);
            }
            if std::env::var_os("SW2SC_TRACE").is_some() {
                eprintln!("trace: {}: {} edges, ways to close its regions: {}", f.name, edges.as_array().map_or(0, Vec::len), json!(ways));
            }
            for way in ways {
                if ctx.late() { break; }
                if step(ctx, sh, i, choices, &picks.with(&key, way), vol, sink) { return true; }
            }
        }
    }
    if matches!(f.kind.as_str(), "revolve" | "revcut") {
        if let Some(profile) = f.profile.as_deref() {
            let tried = format!("line_regions_tried:{profile}");
            if picks.get(&tried).is_none() && !picks.v.keys().any(|k| k.starts_with("line_region:"))
                && ctx.feats.iter().filter(|g| g.profile.as_deref() == Some(profile)).count() == 1
                && f.selected_loops.is_none() && f.regions.is_none() {
                if let Some((_, outlines)) = ctx.by_fname(profile).and_then(|g| g.sketch.as_ref()).and_then(crate::line_regions::line_regions) {
                    let base = picks.with(&tried, json!(true));
                    for n in 0..outlines.len() {
                        if ctx.late() { break; }
                        let p2 = base.with(&format!("line_region:{profile}"), json!(n));
                        if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
                    }
                    return step(ctx, sh, i, choices, &base, vol, sink);
                }
            }
        }
    }
    if matches!(f.kind.as_str(), "revolve" | "revcut") && picks.get(&format!("revolve_profile:{}", f.name)).is_none() {
        if let Some(sk) = f.profile.as_deref().and_then(|p| ctx.by_fname(p)).and_then(|g| g.sketch.clone()) {
            for (line, axis, curves) in design::revolve_closures(&sk) {
                let p2 = picks.with(&format!("revolve_closure:{}", f.profile.as_deref().unwrap()), json!(line))
                    .with(&format!("revolve_profile:{}", f.name), json!({"axis": axis, "loop": curves}));
                if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
            }
            for (_, axis, splits, curves) in design::revolve_halves(&sk) {
                let p2 = picks.with(&format!("revolve_profile:{}", f.name), json!({"axis": axis, "loop": curves, "splits": splits}));
                if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
            }
        }
    }
    // Try a closed profile whose side flags conflict, while retaining the
    // original reading as a separate candidate. Explicit saved selections win.
    if matches!(f.kind.as_str(), "boss" | "cut" | "revolve" | "revcut") && !f.thin_mm.is_some_and(|t| t != 0.0) {
        if let Some(profile) = f.profile.as_deref() {
            let key = format!("profile_lines:{profile}");
            if picks.get(&key).is_none() && picks.get(&format!("line_region:{profile}")).is_none() && f.regions.is_none()
                && !ctx.feats.iter().any(|g| g.profile.as_deref() == Some(profile) && g.selected_loops.is_some()) {
                let lines = ctx.by_fname(profile).and_then(|g| g.sketch.as_ref()).map(design::recoverable_profile_lines).unwrap_or_default();
                if !lines.is_empty() {
                    let p2 = picks.with(&key, json!(lines));
                    if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
                }
            }
        }
    }
    // a tab or edge flange after a cut on a solid copy of the sheet that SolidCraft can't make
    // sheet metal again: before the copy
    let with_early;
    let picks = if ["sheettab", "sheetedge"].contains(&f.kind.as_str()) && not_sheet_again(ctx, choices, picks, &f.name) {
        with_early = picks.with(&format!("early:{}", f.name), json!(true));
        &with_early
    } else {
        picks
    };
    match f.kind.as_str() {
        "boss" | "cut" => {
            let mut seen: Vec<GeoKey> = Vec::new();
            let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
            let first = !sh.order[..i].iter().any(|x| ["boss", "cut", "revolve", "revcut", "surface_thicken", "sweep", "loft", "sheetbase"].contains(&x.kind.as_str()))
                && !ctx.feats[..at].iter().any(|x| x.kind == "import");
            let mut ops = extrude_ops(&f, first);
            // the last solid feature may be left unmerged, where the two only touch: same volume,
            // told apart by area
            // (so may one a later split takes apart: the bodies it splits are kept apart)
            if f.kind == "boss" && !first && ops == [None]
                && (sh.order[i + 1..].iter().any(|x| x.kind == "split")
                    || !sh.order[i + 1..].iter().any(|x| !["sketch", "plane", "absorbed"].contains(&x.kind.as_str()))) {
                ops.push(Some("new_body"));
            }
            if f.from_face {
                // its sketch has no curves of its own (model edges it selects): an extrude of a face
                // of the body so far, each flat one tried, both ways (see the Python)
                if first || at == 0 {
                    return false;
                }
                let prev = ctx.feats[at - 1].name.clone();
                let d_pre = ctx.design(choices, picks, Some(&prev));
                let faces: Vec<Value> = ctx.body_faces(&d_pre).into_iter().filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null())).take(16).collect();
                let mut unchanged: Option<(Choices, Picks, Option<f64>)> = None;
                for x in &faces {
                    for opt in ["positive", "negative"] {
                        for op in &ops {
                            let mut c2 = choices.clone();
                            c2.insert(f.name.clone(), json!([opt, op]));
                            let p2 = picks.with(&format!("face:{}", f.name), json!([x["point"], x["plane_normal"]]));
                            let (_d, r) = ctx.prefix(&c2, &p2, &f.name);
                            if !ok_at(ctx, sh, &r, i) {
                                continue;
                            }
                            let r = r.unwrap();
                            if let Some(vol) = vol {
                                if extrude_unchanged(vol, r.volume.unwrap_or(0.0), &f.kind, *op) {
                                    if unchanged.is_none() && can_keep_unchanged_extrude(&f.kind, *op) {
                                        unchanged = Some((c2.clone(), p2.clone(), r.volume));
                                    }
                                    continue;
                                }
                            }
                            if !sh.reachable(rf.as_ref(), &r, i) {
                                continue;
                            }
                            let key = geometry_key(&r);
                            if seen.contains(&key) {
                                continue;
                            }
                            seen.push(key);
                            if step(ctx, sh, i + 1, &c2, &p2, r.volume, sink) {
                                return true;
                            }
                        }
                    }
                }
                if seen.is_empty() {
                    if let Some((c2, p2, v)) = unchanged {
                        return step(ctx, sh, i + 1, &c2, &p2, v, sink);
                    }
                }
                return false;
            }
            let mut end_spans = crate::features::endrefs::target_spans(&f, ctx.feats, &ctx.planes);
            if f.end_type == Some(2) && !first {
                let prefix = design_before(ctx, sh, i, choices, picks);
                let faces = ctx.body_faces(&prefix);
                end_spans = crate::features::endrefs::next_spans(&f, ctx.feats, &ctx.planes, &faces);
                // the next face the outline meets isn't always the nearest level one (a groove
                // beside it): those where the part has edges along the outline first
                load_ref_edges(ctx);
                if let Some((sk, plane)) = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|g| {
                    let sk = g.sketch.as_ref()?;
                    let k = ctx.planes.get(&g.name).copied().unwrap_or(0).min(sk.planes.len().checked_sub(1)?);
                    Some((sk, &sk.planes[k].0))
                }) {
                    let edges = ctx.ref_edges.as_deref().unwrap_or(&[]);
                    end_spans.sort_by_cached_key(|(side, span)| {
                        let height = if *side == "positive" { *span } else { -*span };
                        -(outline_on_edges(sk, plane, height, edges).round() as i64)
                    });
                }
            }
            // no depth in the file: through all, or up to a flat face of the body so far
            let mut named_spans = Vec::new();
            let mut named_pairs = Vec::new();
            let mut anchor = None;
            let mut tos: Vec<Option<Value>> = Vec::new();
            // (an end the file records as through all is no face)
            if (f.through_all && f.end_type != Some(1) || matches!(f.end_type, Some(4 | 5))) && !first {
                let d0 = design_before(ctx, sh, i, choices, picks);
                let faces = ctx.body_faces(&d0);
                named_spans = named_end_spans(&f, ctx.feats, &d0, &faces, &ctx.planes);
                named_pairs = named_end_pairs(&f, ctx.feats, &d0, &faces, &ctx.planes);
                anchor = anchored_end_pair(&f, ctx.feats, &d0, &faces, &ctx.planes);
                let other_spans = end_spans.into_iter().filter(|(d,v)| !named_spans.iter().any(|(nd,nv)| d == nd && (v-nv).abs() < 1e-6)).collect::<Vec<_>>();
                end_spans = named_spans.iter().copied().chain(other_spans).collect();
                for more in offset_face_spans(&f, ctx.feats, &faces, &ctx.planes) {
                    if !end_spans.iter().any(|(d, v)| *d == more.0 && (v - more.1).abs() < 1e-6) { end_spans.push(more); }
                }
                tos.extend(named_end_faces(&f, ctx.feats, &d0, &faces).into_iter().take(8).map(|face| Some(face["point"].clone())));
                tos.push(None);
                // (a flat face the extrusion runs along can't end it: those last; a boss up to a
                // surface, the farthest face first)
                let frame = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|g| {
                    let sk = g.sketch.as_ref()?;
                    sk.planes.get(ctx.planes.get(&g.name).copied().unwrap_or(0).min(sk.planes.len().saturating_sub(1))).map(|p| p.0)
                });
                let mut flat: Vec<&Value> = faces.iter().filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null())).collect();
                if let Some(([_, _, n], t)) = frame {
                    let far = f.kind == "boss" && f.end_type == Some(4);
                    // a boss up to a surface: first the faces at whose level the part has edges
                    // along the outline, the nearest of them first
                    if far {
                        load_ref_edges(ctx);
                    }
                    let outline = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|g| {
                        let sk = g.sketch.as_ref()?;
                        let k = ctx.planes.get(&g.name).copied().unwrap_or(0).min(sk.planes.len().checked_sub(1)?);
                        Some((sk, &sk.planes[k].0))
                    });
                    let edges = ctx.ref_edges.as_deref().unwrap_or(&[]);
                    flat.sort_by_cached_key(|x| {
                        let along = (0..3).map(|k| x["plane_normal"][k].as_f64().unwrap_or(0.0) * n[k]).sum::<f64>().abs() < 1e-6;
                        let height = (0..3).map(|k| (x["point"][k].as_f64().unwrap_or(0.0) - t[k] * 1000.0) * n[k]).sum::<f64>();
                        let away = (height.abs() * 1000.0) as i64;
                        let marked = far && height.abs() > 1e-6 && outline.is_some_and(|(sk, plane)| outline_on_edges(sk, plane, height, edges) > 0.5);
                        (along, !marked, if marked { away } else if far { -away } else { 0 })
                    });
                }
                for point in flat.into_iter().take(16).map(|x| x["point"].clone())
                    .chain(crate::features::endrefs::curved_face_points(&f, &faces)) {
                    if !tos.contains(&Some(point.clone())) { tos.push(Some(point)); }
                }
                // a distance off a face: each face with the offset either way, so that the
                // dimension stays the file's; a plain depth only where no face gives it
                if let Some(off) = f.depth_mm.filter(|d| f.end_type == Some(5) && d.is_finite() && *d > 0.0) {
                    let faced: Vec<Option<Value>> = tos.iter().flatten()
                        .flat_map(|at| [-off, off].map(|v| Some(json!({"at": at, "off": v})))).collect();
                    tos = faced;
                    tos.push(None);
                }
            } else {
                // a boss through all stops at the far end of the body: written up to the face
                // there, where one is flat and square to it, it goes on doing so when a wall
                // is changed
                if f.kind == "boss" && f.through_all && f.end_type == Some(1) && !first {
                    tos.extend(far_faces(ctx, sh, i, choices, picks, &f).into_iter().map(Some));
                }
                tos.push(None);
            }
            if f.kind == "cut" && matches!(f.end_type, Some(2..=5)) && !first {
                // the face it ends at can be round or slanted, or not be found: where nothing lies
                // beyond it, that is through all (span 0)
                end_spans.extend(["positive", "negative", "symmetric"].map(|side| (side, 0.0)));
            }
            // (a cut up to the next face from a sketch on an offset plane, mid-part: through both
            // ways from there first)
            let mid_part = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|g| g.sketch.as_ref())
                .is_some_and(|sk| sk.planes.first().is_some_and(|p| p.1.ends_with("(on the offset plane)")));
            if f.kind == "cut" && f.end_type == Some(2) && !first && mid_part {
                end_spans.retain(|e| *e != ("symmetric", 0.0));
                end_spans.insert(0, ("symmetric", 0.0));
            }
            // a boss through all reaches as far as the body does: the distance from its sketch
            // plane to the body's box
            let mut spans: HashMap<&str, f64> = HashMap::new();
            // (not first, yet first in the order: built on an imported body)
            if f.through_all && !first && f.kind == "boss" && i > 0 {
                let prev = sh.order[i - 1].name.clone();
                let (_d0, r0) = ctx.prefix(choices, picks, &prev);
                let sk_f = ctx.by_fname(f.profile.as_deref().unwrap_or("")).cloned();
                if let (Some(r0), Some(sk_f)) = (r0, sk_f) {
                    let sk = sk_f.sketch.as_ref().unwrap();
                    if let (Some(lo), Some(hi), false) = (r0.lo, r0.hi, sk.planes.is_empty()) {
                        let pl = &sk.planes[ctx.planes.get(&sk_f.name).copied().unwrap_or(0).min(sk.planes.len() - 1)];
                        let ([_x, _y, n], t) = pl.0;
                        let o = [t[0] * 1000.0, t[1] * 1000.0, t[2] * 1000.0];
                        let mut reach = Vec::new();
                        for a in [lo[0], hi[0]] {
                            for b in [lo[1], hi[1]] {
                                for c in [lo[2], hi[2]] {
                                    reach.push((a - o[0]) * n[0] + (b - o[1]) * n[1] + (c - o[2]) * n[2]);
                                }
                            }
                        }
                        let up = reach.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                        let down = -reach.iter().copied().fold(f64::INFINITY, f64::min);
                        spans.insert("positive", up);
                        spans.insert("negative", down);
                        spans.insert("symmetric", 2.0 * up.max(down));
                    }
                }
            }
            // two equal length parameters: the doubled symmetric span joins the
            // plain ones (both_ways_spans; mirrors verify.py)
            if spans.is_empty() {
                if let Some(s) = both_ways_spans(&f) {
                    spans.insert("symmetric", s);
                }
            }
            // a cut with no depth in a sheet metal part is mostly one linked to the sheet's
            // thickness (through the panel its sketch lies on, not on through the panels across)
            if f.through_all && f.kind == "cut" && !first {
                if let Some(t) = ctx.feats.iter().find(|x| x.kind == "sheetrule").and_then(|x| x.thin_mm) {
                    for k in ["positive", "negative"] {
                        spans.entry(k).or_insert(t);
                    }
                }
            }
            // a sketch whose plane reads through the origin may be on a face of the body so far
            // whose plane wasn't stored: it is tried from each side of the body's box along its normal
            let mut starts: Vec<f64> = Vec::new();
            if !first && i > 0 && !f.through_all && f.depth_mm.is_some_and(|d| d != 0.0) {
                let sk_f = ctx.by_fname(f.profile.as_deref().unwrap_or("")).cloned();
                let pl = sk_f.as_ref().and_then(|x| {
                    let sk = x.sketch.as_ref()?;
                    (!sk.planes.is_empty()).then(|| sk.planes[ctx.planes.get(&x.name).copied().unwrap_or(0).min(sk.planes.len() - 1)].0)
                });
                if let Some(([_x, _y, n], t)) = pl.filter(|p| p.1.iter().all(|c| c.abs() < 1e-12)) {
                    let _ = t;
                    let prev = sh.order[i - 1].name.clone();
                    let (d_pre, r0) = ctx.prefix(choices, picks, &prev);
                    if let Some((Some(lo), Some(hi))) = r0.map(|r| (r.lo, r.hi)) {
                        let mut along = Vec::new();
                        for a in [lo[0], hi[0]] {
                            for b in [lo[1], hi[1]] {
                                for c in [lo[2], hi[2]] {
                                    along.push(a * n[0] + b * n[1] + c * n[2]);
                                }
                            }
                        }
                        let up = along.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                        let down = along.iter().copied().fold(f64::INFINITY, f64::min);
                        // the sides of the body's box, then its flat faces parallel to the sketch (a
                        // pocket's floor), at most 8
                        let mut cands = vec![up, down];
                        if !d_pre.is_null() {
                            for x in ctx.body_faces(&d_pre) {
                                let Some(pn) = x.get("plane_normal").and_then(Value::as_array) else { continue };
                                let pn: Vec<f64> = pn.iter().filter_map(Value::as_f64).collect();
                                let pt: Vec<f64> = x.get("point").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
                                if pn.len() == 3 && pt.len() == 3 && (pn[0] * n[0] + pn[1] * n[1] + pn[2] * n[2]).abs() > 1.0 - 1e-9 {
                                    cands.push(pt[0] * n[0] + pt[1] * n[1] + pt[2] * n[2]);
                                }
                            }
                        }
                        for v in cands {
                            if v.abs() > 1e-6 && starts.iter().all(|w| (v - w).abs() > 1e-6) && starts.len() < 8 {
                                starts.push(v);
                            }
                        }
                    }
                }
            }
            // the file says it starts elsewhere than its sketch's plane (a face, plane or vertex):
            // the heights of the body's flat faces over that plane, and where the extrude has no
            // depth of its own, a span from each to each other one
            let mut from_pairs: Vec<(&'static str, Option<f64>, f64)> = Vec::new();
            if let (Some(3), Some(o)) = (f.start_from, f.start_offset_mm) {
                // "From: Offset": either way from the sketch's plane, going either way; not at all
                // where that plane was found where the extrude starts
                let placed = f.profile.as_deref().and_then(|name| {
                    let sk = ctx.by_fname(name)?.sketch.as_ref()?;
                    sk.planes.get(ctx.planes.get(name).copied().unwrap_or(0).min(sk.planes.len().checked_sub(1)?)).map(|p| p.1.starts_with("the base point"))
                }) == Some(true);
                for start in if placed { vec![0.0] } else { vec![o, -o] } {
                    let span = from_offset_span(&f, o);
                    from_pairs.extend([("positive", span, start), ("negative", span, start)]);
                }
            } else if f.start_from.is_some() && !first && i > 0 {
                let frame = f.profile.as_deref().and_then(|name| {
                    let sk = ctx.by_fname(name)?.sketch.as_ref()?;
                    sk.planes.get(ctx.planes.get(name).copied().unwrap_or(0).min(sk.planes.len().checked_sub(1)?)).map(|p| p.0)
                });
                if let Some(([_, _, n], o)) = frame {
                    let prev = sh.order[i - 1].name.clone();
                    let d_pre = ctx.prefix(choices, picks, &prev).0;
                    let faces = if d_pre.is_null() { vec![] } else { ctx.body_faces(&d_pre) };
                    let mut levels: Vec<f64> = vec![0.0];
                    for x in &faces {
                        if let Some(v) = face_axis_offset(x, n, o.map(|c| c * 1000.0)) {
                            if levels.iter().all(|w| (v - w).abs() > 1e-6) { levels.push(v); }
                        }
                    }
                    levels.sort_by(|a, b| a.abs().total_cmp(&b.abs()));
                    levels.truncate(12);
                    let depth = f.depth_mm.filter(|d| *d != 0.0);
                    for &start in levels.iter().filter(|v| v.abs() > 1e-6) {
                        if depth.is_some() {
                            from_pairs.extend([("positive", None, start), ("negative", None, start)]);
                            continue;
                        }
                        for &end in &levels {
                            let span = end - start;
                            if span.abs() > 1e-6 {
                                from_pairs.push((if span > 0.0 { "positive" } else { "negative" }, Some(span.abs()), start));
                            }
                        }
                    }
                }
            }
            // a boss can't reach past the part: loops of its sketch that do (a stray circle read
            // with the outline) are also tried left out, all together
            let mut drops: Vec<Option<Vec<String>>> = vec![None];
            if f.kind == "boss" && f.regions.is_none() && !f.thin_mm.is_some_and(|t| t != 0.0) {
                if let Some(sk_f) = ctx.by_fname(f.profile.as_deref().unwrap_or("")).cloned() {
                    let sk = sk_f.sketch.as_ref().unwrap();
                    if !sk.planes.is_empty() {
                        let pl = sk.planes[ctx.planes.get(&sk_f.name).copied().unwrap_or(0).min(sk.planes.len() - 1)].0;
                        let out_ids = outside_loops(sk, &pl, rf.as_ref());
                        if !out_ids.is_empty() && design::loops(sk).iter().any(|(ids, _)| !ids.iter().any(|c| out_ids.contains(c))) {
                            drops.push(Some(out_ids));
                        }
                    }
                }
            }
            // Saved contour selections take precedence, including selections by another
            // feature sharing this sketch. Otherwise try the inner concentric disks.
            if matches!(f.kind.as_str(), "boss" | "cut") && !f.thin_mm.is_some_and(|t| t != 0.0)
                && f.profile.is_some() && f.regions.is_none()
                && !ctx.feats.iter().any(|g| g.profile == f.profile && g.selected_loops.is_some()) {
                if ctx.ref_edges.is_none() && ctx.by_fname(f.profile.as_deref().unwrap_or(""))
                    .and_then(|g| g.sketch.as_ref()).is_some_and(|sk| !overlapping_circle_drops(sk).is_empty()) {
                    load_ref_edges(ctx);
                }
                if let Some(sk) = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|g| g.sketch.as_ref()) {
                    for ids in nested_circle_drops(sk).into_iter().chain(nested_loop_drops(sk)).chain(outer_loop_drop(sk)) {
                        if !drops.iter().any(|d| d.as_ref() == Some(&ids)) {
                            drops.push(Some(ids));
                        }
                    }
                    if !sk.planes.is_empty() {
                        let k = ctx.planes.get(f.profile.as_deref().unwrap_or("")).copied().unwrap_or(0).min(sk.planes.len() - 1);
                        if let Some(ids) = supported_circle_drop(sk, &sk.planes[k].0, ctx.ref_edges.as_deref().unwrap_or(&[]), &ctx.ref_edge_lengths) {
                            if std::env::var_os("SW2SC_TRACE").is_some() {
                                eprintln!("trace: {}: reference-supported crossing contour first", f.name);
                            }
                            drops.retain(|d| d.as_ref() != Some(&ids));
                            drops.insert(0, Some(ids));
                        }
                    }
                    // (a circle stored twice that made no face: without it first)
                    let twice: Vec<String> = sk.twice_circles.iter().map(|n| format!("c{}", n + 1)).collect();
                    if !twice.is_empty() {
                        drops.retain(|d| d.as_ref() != Some(&twice));
                        drops.insert(0, Some(twice));
                    }
                }
            }
            let sides: Vec<Option<&str>> = if f.thin_mm.is_some_and(|t| t != 0.0) { vec![Some("center"), Some("inside"), Some("outside")] } else { vec![None] };
            // a cut whose sketch is one open chain (its ends on the part's outline): closed on
            // either side
            let open_sk = f.profile.clone().unwrap_or_default();
            let open_chain = f.kind == "cut" && ctx.by_fname(&open_sk).and_then(|x| x.sketch.as_ref()).is_some_and(|sk| design::open_chain_ends(sk).is_some());
            // (Â±2: its ends carried on along the line through them, not along the chain)
            let opens: Vec<Option<f64>> = if open_chain { vec![Some(1.0), Some(-1.0), Some(2.0), Some(-2.0)] } else { vec![None] };
            // arcs whose way round the file doesn't settle (no line along them at either end): all
            // of them the long way first, then the shorter way, then each alone the long way (a
            // hole through a plate drawn as one arc with a tab out to the rim, its two ends on
            // lines across it); a long way that reaches further past the part's box than the
            // shorter one goes last (a boss can't stick out, and a cut so drawn is mostly a
            // pocket the arc closes on the inside)
            let short = ctx.by_fname(&open_sk).and_then(|x| x.sketch.as_ref()).map(design::short_arcs).unwrap_or_default();
            let mut longs = arc_orders(&short);
            if !short.is_empty() {
                let sk_f = ctx.by_fname(&open_sk).cloned();
                let past = |l: &Option<Vec<usize>>| -> f64 {
                    let Some(sk_f) = sk_f.as_ref() else { return 0.0 };
                    let Some(sk) = sk_f.sketch.as_ref() else { return 0.0 };
                    if sk.planes.is_empty() {
                        return 0.0;
                    }
                    let pl = sk.planes[ctx.planes.get(&sk_f.name).copied().unwrap_or(0).min(sk.planes.len() - 1)].0;
                    let mut sk = sk.clone();
                    sk.long_arcs = l.iter().flatten().copied().collect();
                    past_box(&sk, &pl, rf.as_ref())
                };
                let tol = ctx.rf.as_ref().and_then(|e| Some((e.lo?, e.hi?))).map_or(1e-3, |(lo, hi)| REL * (0..3).map(|k| hi[k] - lo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0));
                let plain = past(&None);
                let (later, first): (Vec<_>, Vec<_>) = longs.drain(..).partition(|l| l.is_some() && past(l) > plain + tol);
                longs = first.into_iter().chain(later).collect();
                // the way round the part's own edges show for each arc before all of these
                load_ref_edges(ctx);
                let shown = sk_f.as_ref().and_then(|f| {
                    let sk = f.sketch.as_ref()?;
                    let plane = &sk.planes.get(ctx.planes.get(&f.name).copied().unwrap_or(0).min(sk.planes.len().checked_sub(1)?))?.0;
                    Some(turned_arcs(sk, plane, &short, ctx.ref_edges.as_deref()?))
                });
                if let Some(turned) = shown.filter(|t| !t.is_empty()).map(Some) {
                    longs.retain(|l| *l != turned);
                    longs.insert(0, turned);
                }
                // before those, the way round the arcs' own records say, with what the edges show
                let said = sk_f.as_ref().and_then(|f| f.sketch.as_ref()).map(|sk| recorded_long(sk, &short)).unwrap_or_default();
                if !said.is_empty() {
                    let mut all = said;
                    all.extend(longs.first().cloned().flatten().unwrap_or_default());
                    all.sort_unstable();
                    all.dedup();
                    longs.retain(|l| l.as_ref() != Some(&all));
                    longs.insert(0, Some(all));
                }
            }
            let mut unchanged: Option<(Choices, Picks, Option<f64>)> = None;
            let mut cuts_nothing: Option<(Choices, Picks, Option<f64>)> = None;
            let mut solid_later: Vec<(Choices, Picks)> = Vec::new();
            // the box of the build before it (from the cache)
            let prev_box = if i > 0 {
                let prev = sh.order[i - 1].name.clone();
                ctx.prefix(choices, picks, &prev).1.and_then(|e| Some((e.lo?, e.hi?)))
            } else {
                None
            };
            let box_tol = ctx
                .rf
                .as_ref()
                .and_then(|e| {
                    let (lo, hi) = (e.lo?, e.hi?);
                    Some(REL * (0..3).map(|k| hi[k] - lo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0))
                })
                .unwrap_or(1e-3);
            let mut ways: Vec<(Option<&str>, Option<f64>, Option<Vec<usize>>)> = Vec::new();
            for s in &sides {
                for o in &opens {
                    for l in &longs {
                        ways.push((*s, *o, l.clone()));
                    }
                }
            }
            let own_frame = f.profile.as_ref().and_then(|name| {
                let k = ctx.planes.get(name).copied().unwrap_or(0);
                ctx.by_fname(name)?.sketch.as_ref()?.planes.get(k).map(|p| p.0)
            });
            let normal = own_frame.map(|p| p.0[2]);
            let own_start = own_frame.and_then(|p| extrudeends::recorded_start(&f, &p));
            if let Some(start) = own_start {
                starts.retain(|v| (v - start).abs() > 1e-6);
                starts.insert(0, start);
            }
            if let Some(from) = f.hole.get("from_mm").and_then(Value::as_f64) {
                for start in [from, -from] {
                    starts.retain(|v| (v - start).abs() > 1e-6);
                    starts.insert(0, start);
                }
            }
            let order = if first {
                let frame = f.profile.as_ref().and_then(|name| {
                    let k = ctx.planes.get(name).copied().unwrap_or(0);
                    ctx.by_fname(name)?.sketch.as_ref()?.planes.get(k).map(|p| &p.0)
                });
                match (f.profile.as_deref(), frame) {
                    (Some(name), Some(frame)) => first_extrude_directions(ctx.feats, name, frame),
                    _ => ["positive", "negative", "symmetric"],
                }
            } else { through_order(ctx, &f) };
            let mut order = extrude_order(&f, order);
            if f.kind == "cut" && f.end_type == Some(2) && !first && mid_part {
                order.sort_by_key(|side| *side != "symmetric"); // stable
            }
            let mut attempts: Vec<Attempt> = Vec::new();
            for (side, open, long) in &ways {
                for to in &tos {
                    for op in &ops {
                        let mut turns: Vec<extrudeends::Way> = Vec::new();
                        for opt in order {
                            // (a mid-plane extrude is symmetric whatever is chosen)
                            if f.mid_plane && opt != "symmetric" {
                                continue;
                            }
                            // (first the depths its end reference gives, see `endrefs`)
                            for sp in extrude_spans(&f, opt, &end_spans, &spans) {
                                turns.extend(std::iter::once(None).chain(starts.iter().map(|s| Some(*s))).map(|st| (opt, sp, st)));
                            }
                        }
                        extrudeends::order_ways(&f, *op, &mut turns, normal, own_start);
                        for (opt, sp, st) in turns {
                            // (an end a distance off a face takes the loops left out as a depth
                            // does: else a plain depth, not the file's dimension, is what matches)
                            for dr in &drops {
                                if to.as_ref().is_some_and(|t| dr.is_some() && t.get("off").is_none()) || to.is_some() && (sp.is_some() || opt == "symmetric") || st.is_some() && (to.is_some() || sp.is_some_and(|sp| sp != 0.0 || !f.hole.contains_key("from_mm"))) {
                                    continue;
                                }
                                attempts.push((*side, *open, long.clone(), to.clone(), *op, opt, sp, st, dr.clone()));
                            }
                        }
                    }
                }
            }
            if !f.mid_plane && !f.through_all {
                let mut preferred: Vec<Attempt> = Vec::new();
                for &(direction, span, start) in &named_pairs {
                    for (side, open, long) in &ways {
                        for op in &ops {
                            for drop in &drops {
                                preferred.push((*side, *open, long.clone(), None, *op, direction, Some(span), Some(start), drop.clone()));
                            }
                        }
                    }
                }
                preferred.append(&mut attempts);
                attempts = preferred;
            }
            let mut pair_first = false;
            if !f.mid_plane && !f.through_all {
                if let (Some((plain, pair)), Some(way), Some(op)) = (anchor, ways.first(), ops.first()) {
                    // Compare just the default prefix for the plain span and
                    // its source-bounded pair before descending either branch.
                    let a = probe_extrude_span(ctx, choices, picks, &f, way, *op, plain.0, plain.1, None);
                    let b = probe_extrude_span(ctx, choices, picks, &f, way, *op, pair.0, pair.1, Some(pair.2));
                    pair_first = prefer_paired_prefix(a.as_ref(), b.as_ref());
                    named_spans.retain(|(d,v)| *d != plain.0 || (*v-plain.1).abs() >= 1e-6);
                    named_spans.insert(0, plain);
                    named_pairs.retain(|(d,v,s)| *d != pair.0 || (*v-pair.1).abs() >= 1e-6 || (*s-pair.2).abs() >= 1e-6);
                    named_pairs.insert(0, pair);
                    if !attempts.iter().any(|a| a.3.is_none() && a.5 == pair.0 && a.6.is_some_and(|v| (v-pair.1).abs() < 1e-6) && a.7.is_some_and(|v| (v-pair.2).abs() < 1e-6)) {
                        for (side, open, long) in &ways {
                            for op in &ops {
                                for drop in &drops {
                                    attempts.insert(0, (*side, *open, long.clone(), None, *op, pair.0, Some(pair.1), Some(pair.2), drop.clone()));
                                }
                            }
                        }
                    }
                }
            }
            // Compare the default plain span and any source-bounded pair before
            // descending. Prefer plain when their prefix evidence agrees;
            // retain all remaining sketch and start/end variations.
            attempts.sort_by_key(|a| {
                let default_sketch = ways.first().is_some_and(|(side, open, long)| a.0 == *side && a.1 == *open && a.2 == *long)
                    && ops.first().is_some_and(|op| a.4 == *op) && a.8.is_none();
                let plain = a.3.is_none() && a.7.is_none() && a.6.is_some_and(|sp|
                    named_spans.iter().any(|(dir, v)| *dir == a.5 && (*v-sp).abs() < 1e-6));
                let first_plain = plain && default_sketch && a.6.is_some_and(|sp|
                    named_spans.first().is_some_and(|(dir, v)| *dir == a.5 && (*v-sp).abs() < 1e-6));
                let pair = if a.3.is_none() { a.6.zip(a.7).and_then(|(sp, st)|
                    named_pairs.iter().position(|(dir, v, start)| *dir == a.5 && (*v-sp).abs() < 1e-6 && (*start-st).abs() < 1e-6)) } else { None };
                let anchored = pair == Some(0) && anchor.is_some();
                if first_plain { (if pair_first { 1 } else { 0 }, 0) }
                else if anchored && default_sketch { (if pair_first { 0 } else { 1 }, 0) }
                else if let Some(i) = pair { (if default_sketch { 2 } else { 3 }, i) }
                else if plain { (4, 0) }
                else { (5, 0) }
            });
            if !from_pairs.is_empty() {
                // tried before the sketch's plane: those leaving more of the part's edges first
                let mut ranked: Vec<((bool, i64), Attempt, GeoKey)> = Vec::new();
                for (side, open, long) in &ways {
                    for op in &ops {
                        let recorded = extrudeends::recorded_direction(&f, *op, normal);
                        for &(direction, span, start) in &from_pairs {
                            if ctx.late() { return false; }
                            let a: Attempt = (*side, *open, long.clone(), None, *op, direction, span, Some(start), None);
                            let mut c2 = choices.clone();
                            c2.insert(f.name.clone(), json!([direction, op]));
                            let mut p = picks.with(&format!("start:{}", f.name), json!(start));
                            if let Some(sp) = span { p = p.with(&format!("span:{}", f.name), json!(sp)); }
                            let (d, r) = ctx.prefix(&c2, &p, &f.name);
                            if !ok_at(ctx, sh, &r, i) { continue; }
                            let key = geometry_key(r.as_ref().unwrap());
                            ranked.push((from_pair_rank(recorded, direction, edges_off(ctx, &d)), a, key));
                        }
                    }
                }
                // the sketch mirrored on another of its recorded planes, where that takes as much
                // and leaves clearly more of the part's edges: that plane first
                if f.kind == "cut" && picks.get(&format!("plane_retry:{}", f.name)).is_none() {
                    if let Some(k) = mirrored_plane(ctx, &f, choices, picks, vol, &ranked) {
                        let Some(profile) = f.profile.clone() else { return false };
                        let previous = ctx.planes.insert(profile.clone(), k);
                        if std::env::var_os("SW2SC_TRACE").is_some() {
                            eprintln!("trace: {}: its sketch mirrored on plane {k} fits the part's edges better", f.name);
                        }
                        let p2 = picks.with(&format!("plane_retry:{}", f.name), json!("mirrored"));
                        let found = step(ctx, sh, i, choices, &p2, vol, sink);
                        match previous { Some(old) => ctx.planes.insert(profile, old), None => ctx.planes.remove(&profile) };
                        if found { return true; }
                    }
                }
                ranked.sort_by_key(|x| x.0);
                // the same solid from either end is one way; the best few are enough
                let mut seen: Vec<GeoKey> = Vec::new();
                ranked.retain(|x| { let new = !seen.contains(&x.2); seen.push(x.2.clone()); new });
                ranked.truncate(8);
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    for ((_, off), a, _) in ranked.iter().take(6) {
                        eprintln!("trace: {}: from {:?}, {:?} {} deep: {off} mm of edges off the part", f.name, a.7, a.6, a.5);
                    }
                }
                let mut first: Vec<Attempt> = ranked.into_iter().map(|x| x.1).collect();
                first.append(&mut attempts);
                attempts = first;
            }
            // in a sheet metal part, the ways and starts first whose build leaves most of the part's
            // edges (a cut up from the sheet's plane takes the sheet there, but not the wall bent
            // down from it; one drawn on the sheet's other face ends its thickness higher), unless the
            // lines of its sketch along the part's edges have said which way already (not on a solid
            // the sheet is made from after it: that one's edges aren't the part's)
            if !first && i > 0 && f.kind == "cut" && !open_chain && order[0] == "positive" && !sh.order[i..].iter().any(|x| x.kind == "sheetconvert") {
                if let Some(t) = ctx.feats.iter().find(|x| x.kind == "sheetrule").and_then(|x| x.thin_mm) {
                    by_edges(ctx, &f, &sh.order[i - 1].name, choices, picks, &mut attempts, t);
                }
            }
            // a cut may keep its profile and take the rest (SolidWorks' flip side to cut): the ways
            // not up to a face and with no loop left out, flipped, after all the others (never on a
            // solid copy of the sheet)
            let unflipped = attempts.len();
            if f.kind == "cut" && !first && !open_chain && !f.thin_mm.is_some_and(|t| t != 0.0) {
                let flipped: Vec<Attempt> = attempts.iter().filter(|a| a.3.is_none() && a.8.is_none()).cloned().collect();
                attempts.extend(flipped);
            }
            // a solid that sticks out of the part's box, which a cut's flipped way brings inside:
            // that way first, not after every other
            let part = rf.as_ref().and_then(|r| r.lo.zip(r.hi));
            let within = |lo: [f64; 3], hi: [f64; 3]| part.is_some_and(|(plo, phi)| (0..3).all(|k| lo[k] >= plo[k] - box_tol && hi[k] <= phi[k] + box_tol));
            if attempts.len() > unflipped && prev_box.is_some_and(|(lo, hi)| !within(lo, hi)) {
                let mut tried: Vec<GeoKey> = Vec::new();
                for (_, _, _, _, op, opt, sp, st, _) in attempts[unflipped..].to_vec() {
                    if ctx.late() { return false; }
                    let mut c2 = choices.clone();
                    c2.insert(f.name.clone(), json!([opt, op]));
                    let mut p_to = picks.with(&format!("flipside:{}", f.name), json!(true));
                    if let Some(sp) = sp {
                        p_to = p_to.with(&format!("span:{}", f.name), json!(sp));
                    }
                    if let Some(st) = st {
                        p_to = p_to.with(&format!("start:{}", f.name), json!(st));
                    }
                    let (_d, r) = ctx.prefix(&c2, &p_to, &f.name);
                    if !ok_at(ctx, sh, &r, i) {
                        continue;
                    }
                    let r = r.unwrap();
                    let key = geometry_key(&r);
                    if !r.lo.zip(r.hi).is_some_and(|(lo, hi)| within(lo, hi)) || !sh.reachable(rf.as_ref(), &r, i) || tried.contains(&key) {
                        continue;
                    }
                    tried.push(key);
                    if step(ctx, sh, i + 1, &c2, &p_to, r.volume, sink) {
                        return true;
                    }
                }
            }
            let mut unflipped = unflipped;
            if ctx.by_surfaces {
                // every way built once, and only the few likeliest gone on from
                let mut ranked: Vec<((i64, i64), Attempt, GeoKey)> = Vec::new();
                for a in &attempts[..unflipped] {
                    if ctx.late() { return false; }
                    let (side, open, long, to, op, opt, sp, st, dr) = a;
                    let mut c2 = choices.clone();
                    c2.insert(f.name.clone(), json!([opt, op]));
                    let mut p = picks.clone();
                    if let Some(to) = to {
                        p = p.with(&format!("to:{}", f.name), to.get("at").unwrap_or(to).clone());
                        if let Some(off) = to.get("off") { p = p.with(&format!("tooffset:{}", f.name), off.clone()); }
                    }
                    if let Some(sp) = sp { p = p.with(&format!("span:{}", f.name), json!(sp)); }
                    if let Some(st) = st { p = p.with(&format!("start:{}", f.name), json!(st)); }
                    if let Some(dr) = dr { p = p.with(&format!("drop:{}", f.name), json!(dr)); }
                    if let Some(side) = side { p = p.with(&format!("thin:{}", f.name), json!(side)); }
                    if let Some(o) = open { p = p.with(&format!("open:{open_sk}"), json!(o)); }
                    if let Some(l) = long { p = p.with(&format!("long:{open_sk}"), json!(l)); }
                    let (d, r) = ctx.prefix(&c2, &p, &f.name);
                    if !ok_at(ctx, sh, &r, i) { continue; }
                    let key = geometry_key(r.as_ref().unwrap());
                    ranked.push((surfaces_off(ctx, &d), a.clone(), key));
                }
                ranked.sort_by_key(|x| x.0);
                let mut seen: Vec<GeoKey> = Vec::new();
                ranked.retain(|x| { let new = !seen.contains(&x.2); seen.push(x.2.clone()); new });
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    for (off, a, _) in ranked.iter().take(6) {
                        eprintln!("trace: {}: {} from {:?}, {:?} deep, long {:?}: {off:?} mm2 off and on the part's surfaces", f.name, a.5, a.7, a.6, a.2);
                    }
                }
                ranked.truncate(BY_SURFACES_WAYS);
                attempts = ranked.into_iter().map(|x| x.1).collect();
                unflipped = attempts.len();
            }
            let mut mirrored: Vec<(Choices, Picks, Option<f64>, GeoKey)> = Vec::new();
            let mut center_later: Vec<(Choices, Picks, Option<f64>)> = Vec::new();
            let mut defer_by_center = true;
            // walls with a draft lean in or, tried second, out
            let leans: &[bool] = if f.draft_deg_sides.is_some() { &[false, true] } else { &[false] };
            for ((nth, (side, open, long, to, op, opt, sp, st, dr)), lean) in
                attempts.into_iter().enumerate().flat_map(|a| leans.iter().map(move |w| (a.clone(), *w))) {
                let mut c2 = choices.clone();
                c2.insert(f.name.clone(), json!([opt, op]));
                let mut p_to = picks.clone();
                if let Some(to) = &to {
                    p_to = p_to.with(&format!("to:{}", f.name), to.get("at").unwrap_or(to).clone());
                    if let Some(off) = to.get("off") {
                        p_to = p_to.with(&format!("tooffset:{}", f.name), off.clone());
                    }
                }
                if let Some(sp) = sp {
                    p_to = p_to.with(&format!("span:{}", f.name), json!(sp));
                }
                if let Some(st) = st {
                    p_to = p_to.with(&format!("start:{}", f.name), json!(st));
                }
                if let Some(dr) = &dr {
                    p_to = p_to.with(&format!("drop:{}", f.name), json!(dr));
                }
                if let Some(side) = side {
                    p_to = p_to.with(&format!("thin:{}", f.name), json!(side));
                }
                if let Some(o) = open {
                    p_to = p_to.with(&format!("open:{open_sk}"), json!(o));
                }
                if let Some(l) = &long {
                    p_to = p_to.with(&format!("long:{open_sk}"), json!(l));
                }
                // (no way of it as drawn changes the solid: its profile's other frames as drawn,
                // before any with the other side kept, which takes nearly the whole part on a
                // wrong frame)
                if nth == unflipped && f.kind == "cut" && !open_chain && seen.is_empty() && solid_later.is_empty()
                    && picks.get(&format!("plane_retry:{}", f.name)).is_none()
                    && retry_planes(ctx, sh, i, &f, choices, picks, vol, json!("unflipped"), sink) {
                    return true;
                }
                if nth >= unflipped {
                    if picks.get(&format!("plane_retry:{}", f.name)).and_then(Value::as_str) == Some("unflipped") {
                        break;
                    }
                    p_to = p_to.with(&format!("flipside:{}", f.name), json!(true));
                }
                if lean {
                    p_to = p_to.with(&format!("draftout:{}", f.name), json!(true));
                }
                let by_curves = format!("curves:{}", f.name);
                if ctx.by_curves.contains(&f.name) {
                    p_to = p_to.with(&by_curves, json!(true));
                }
                // (a profile that doesn't close fails every way: once is enough, and what is left
                // of its other side is no profile either)
                let drawn = profile_key(&f, &c2, &p_to);
                if ctx.unclosed.contains(&drawn) {
                    continue;
                }
                let (_d, mut r) = ctx.prefix(&c2, &p_to, &f.name);
                if r.as_ref().is_some_and(|r| sides_unknown(&f, r)) && ctx.by_curves.insert(f.name.clone()) {
                    p_to = p_to.with(&by_curves, json!(true));
                    r = ctx.prefix(&c2, &p_to, &f.name).1;
                }
                if r.as_ref().is_some_and(|r| never_closes(&f, r)) {
                    ctx.unclosed.insert(drawn);
                    continue;
                }
                ctx.closed.insert(f.name.clone());
                if nth < unflipped {
                    if let Some(p3) = on_solid(ctx, &f, &p_to, &r) {
                        solid_later.push((c2.clone(), p3));
                    }
                }
                if !ok_at(ctx, sh, &r, i) {
                    continue;
                }
                let r = r.unwrap();
                let v = r.volume.unwrap_or(0.0);
                if let Some(vol) = vol {
                    // (one that trims no volume but the box, a sliver of no
                    // thickness, does change it)
                    let same_box = match (prev_box, r.lo, r.hi) {
                        (Some((plo, phi)), Some(lo), Some(hi)) => (0..3).all(|k| (lo[k] - plo[k]).abs() <= box_tol && (hi[k] - phi[k]).abs() <= box_tol),
                        _ => true,
                    };
                    if extrude_unchanged(vol, v, &f.kind, op) && same_box {
                        if unchanged.is_none() && nth < unflipped && can_keep_unchanged_extrude(&f.kind, op) {
                            unchanged = Some((c2.clone(), p_to.clone(), r.volume));
                        }
                        // (in a part of several bodies, a cut can find its material already
                        // taken: the one before it may have reached bodies it did not there)
                        let bodies = f.kind == "cut" && op != Some("join") && ctx.feats.iter().any(|g| g.own_body);
                        if cuts_nothing.is_none() && nth < unflipped && (bodies || may_cut_nothing(&f, op)) {
                            cuts_nothing = Some((c2.clone(), p_to.clone(), r.volume));
                        }
                        continue;
                    }
                }
                if !sh.reachable(rf.as_ref(), &r, i) {
                    continue;
                }
                let key = geometry_key(&r);
                if seen.contains(&key) {
                    continue; // the same solid another way: one is enough
                }
                // (one as a solid tried already but for where its mass sits, a mirror image of
                // it, after all the others)
                if seen.iter().any(|k: &GeoKey| k.same_but_mass(&key)) {
                    mirrored.push((c2, p_to, r.volume, key));
                    continue;
                }
                seen.push(key);
                // (a both-ways extrude of two depths keeps the recorded way round first: its
                // recorded centre chose the sides swapped)
                if defer_by_center && !f.both_ways && prefix_center_matches(&f, &r) == Some(false) {
                    if center_later.len() < 8 {
                        center_later.push((c2, p_to, r.volume));
                        continue;
                    }
                    // Bound the delay. Keep the original order of the deferred
                    // candidates when the recorded center cannot distinguish them.
                    defer_by_center = false;
                    for (c3, p3, v) in std::mem::take(&mut center_later) {
                        if ctx.late() { return false; }
                        if step(ctx, sh, i + 1, &c3, &p3, v, sink) { return true; }
                    }
                }
                if step(ctx, sh, i + 1, &c2, &p_to, r.volume, sink) {
                    return true;
                }
            }
            for (c2, p_to, v) in center_later {
                if ctx.late() { return false; }
                if step(ctx, sh, i + 1, &c2, &p_to, v, sink) { return true; }
            }
            // the ways SolidCraft refused on the sheet only as sheet metal: on a solid copy of it
            // (those through all, by how much of what they leave the part has: a lip bent down
            // from the sketch's plane stands on past a cut up from it)
            let plain = solid_later.iter().take_while(|(_, p)| !p.v.contains_key(&format!("to:{}", f.name))).count();
            if f.through_all && f.kind == "cut" && plain > 1 {
                let rest = solid_later.split_off(plain);
                let mut ranked: Vec<(i64, (Choices, Picks))> = Vec::new();
                for (c2, p_to) in solid_later {
                    let (d, r) = ctx.prefix(&c2, &p_to, &f.name);
                    let off = if r.is_some_and(|e| e.errors.is_empty()) { edges_off(ctx, &d) } else { i64::MAX };
                    ranked.push((off, (c2, p_to)));
                }
                ranked.sort_by_key(|x| x.0); // stable
                solid_later = ranked.into_iter().map(|x| x.1).chain(rest).collect();
            }
            for (c2, p_to) in solid_later {
                if ctx.late() {
                    return false;
                }
                let (_d, r) = ctx.prefix(&c2, &p_to, &f.name);
                if !ok_at(ctx, sh, &r, i) {
                    continue;
                }
                let r = r.unwrap();
                if !sh.reachable(rf.as_ref(), &r, i) {
                    continue;
                }
                let key = geometry_key(&r);
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                if step(ctx, sh, i + 1, &c2, &p_to, r.volume, sink) {
                    return true;
                }
            }
            for (c2, p_to, v, key) in mirrored {
                if ctx.late() {
                    return false;
                }
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                if step(ctx, sh, i + 1, &c2, &p_to, v, sink) {
                    return true;
                }
            }
            // no way of it changes the solid (a boss inside one before it, from the same sketch):
            // it adds nothing, and the rest goes on from the solid as it was
            // (not an open chain closed on a side, nor a Hole Wizard slot: one that cuts nothing
            // is on the wrong plane)
            if seen.is_empty() && !open_chain && f.cls != "moHoleWzd_c" {
                if let Some((c2, p_to, v)) = unchanged {
                    return step(ctx, sh, i + 1, &c2, &p_to, v, sink);
                }
            }
            // (no way its profile is drawn closes, on any frame and after any other choice; one
            // that ends at the part's edges may close on another frame the file gives its sketch)
            let by_edges = f.edge_regions.as_ref().is_some_and(|e| e.0.planes.len() > 1);
            if seen.is_empty() && !by_edges && !ctx.closed.contains(&f.name) && ctx.unclosed.iter().any(|k| k.starts_with(&format!("{}:", f.name)))
                && picks.get(&format!("line_regions_tried:{open_sk}")).is_none()
                && ctx.by_fname(&open_sk).and_then(|x| x.sketch.as_ref()).is_some_and(|sk| sk.alt_centres.is_empty()) && !picks.v.contains_key(&format!("profile_lines:{open_sk}")) {
                ctx.hopeless = Some(f.name.clone());
                return false;
            }
            // A failed cut can be on another recorded parallel frame. Retry
            // that profile locally before the outer Cartesian plane search.
            // Never change a profile already used by the prefix.
            if seen.is_empty() && picks.get(&format!("plane_retry:{}", f.name)).is_none()
                && retry_planes(ctx, sh, i, &f, choices, picks, vol, json!(true), sink) {
                return true;
            }
            if let Some((c2, p_to, v)) = cuts_nothing.filter(|_| !ctx.late()) {
                return step(ctx, sh, i + 1, &c2, &p_to, v, sink);
            }
            false
        }
        "surface_offset" => {
            if ctx.late() { return false; }
            let (Some(source), Some(curve)) = (f.surface_source.as_deref(), f.surface_face_curve.as_deref()) else { return false; };
            if f.surface_edge_curves.len() != 2 { return false; }
            let (before, _) = ctx.prefix(choices, picks, source);
            let suffix = format!(":side:{curve}");
            let faces: Vec<Value> = ctx.body_faces(&before).into_iter()
                .filter(|face| face["body"].as_str() == Some(source)
                    && face["name"].as_str().is_some_and(|name| name.ends_with(&suffix)))
                .collect();
            if faces.len() != 1 || !faces[0]["point"].is_array() { return false; }
            let p2 = picks.with(&format!("surface_offset:{}", f.name), faces[0]["point"].clone());
            let (_d, r) = ctx.prefix(choices, &p2, &f.name);
            let Some(r) = r.filter(|r| r.errors.is_empty()) else { return false; };
            step(ctx, sh, i + 1, choices, &p2, r.volume, sink)
        }
        "surface_extend" => {
            if ctx.late() { return false; }
            let Some(source) = f.surface_source.as_deref() else { return false; };
            let selected = ctx.feats.iter().find(|g| g.name == source && g.kind == "surface_offset")
                .and_then(|surface| Some((surface.surface_source.clone()?, surface.surface_face_curve.clone()?)));
            let Some((solid, face_curve)) = selected else { return false; };
            let (before, _) = ctx.prefix(choices, picks, source);
            let Some(all_edges) = ctx.ev.edges(&before).and_then(|v| v.as_array().cloned()) else { return false; };
            let Some(points) = surface_extend_points(&all_edges, &solid, source, &face_curve, &f.surface_extend_edge_curves) else { return false; };
            let p2 = picks.with(&format!("surface_extend:{}", f.name), json!(points));
            let (_d, r) = ctx.prefix(choices, &p2, &f.name);
            let Some(r) = r.filter(|r| r.errors.is_empty()) else { return false; };
            step(ctx, sh, i + 1, choices, &p2, r.volume, sink)
        }
        "surface_revolve" => {
            if ctx.late() { return false; }
            let (_d, r) = ctx.prefix(choices, picks, &f.name);
            // A surface body has no volume, so the solid-prefix gate always rejects it.
            // `faced` flips its normals; Thicken already tries both signs, so its default
            // orientation covers both resulting solid shapes without duplicate surface builds.
            let Some(r) = r.filter(|r| r.errors.is_empty()) else { return false; };
            step(ctx, sh, i + 1, choices, picks, r.volume, sink)
        }
        "surface_thicken" => {
            let mut seen = Vec::new();
            for symmetric in [false, true] {
                for sign in [1.0, -1.0] {
                    if ctx.late() { return false; }
                    let p2 = picks.with(&format!("surface_thicken:{}", f.name), json!({"sign": sign, "symmetric": symmetric}));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) { return true; }
                }
            }
            false
        }
        "revolve" | "revcut" => {
            // the sketch, axis and angle come from the feature and its sketch; the outer search
            // chooses between the axes the sketch records and the two directions
            let (_d, r) = ctx.prefix(choices, picks, &f.name);
            if !ok_at(ctx, sh, &r, i) {
                return false;
            }
            let r = r.unwrap();
            if !sh.reachable(rf.as_ref(), &r, i) {
                return false;
            }
            step(ctx, sh, i + 1, choices, picks, r.volume, sink)
        }
        "shell" => {
            // open at each flat face of the body so far (those fitting the face SolidWorks names first)
            let d0 = ctx.design(choices, picks, None);
            if d0["features"].as_array().is_some_and(|out|
                crate::shell_cylinder::shell_cylinder(ctx.feats, out, &f, 1).is_some()) {
                let p2 = picks.with(&format!("shell_cylinder:{}", f.name), json!(true));
                let mut seen = Vec::new();
                if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                    return true;
                }
            }
            let want = want_face(ctx, &f, &d0).map(|(k, id)| (k, id));
            let faces = ctx.body_faces(&d0);
            let mut flat: Vec<&Value> = faces.iter().filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null())).collect();
            flat.sort_by_key(|x| !fits_face(x, &want, &d0));
            // a shell may open several faces: those the part keeps little of, together first
            if ctx.ref_faces.is_none() {
                let reference = ctx.reference.clone();
                ctx.ref_faces = Some(fillets::body_faces(&reference, ctx.ev));
            }
            let theirs = ctx.ref_faces.as_deref().unwrap_or(&[]);
            let mut gone: Vec<(&Value, f64)> = flat.iter().map(|&x| (x, kept_of(x, theirs))).filter(|x| x.1 < 0.5).collect();
            gone.sort_by(|a, b| a.1.total_cmp(&b.1));
            gone.truncate(4);
            let mut open: Vec<Vec<&Value>> = Vec::new();
            if gone.len() > 2 {
                open.push(gone.iter().map(|x| x.0).collect());
            }
            for (a, x) in gone.iter().enumerate() {
                open.extend(gone[a + 1..].iter().map(|y| vec![x.0, y.0]));
            }
            open.extend(flat.into_iter().take(16).map(|x| vec![x]));
            let mut seen = Vec::new();
            for faces in open {
                let points: Vec<&Value> = faces.iter().map(|x| &x["point"]).collect();
                let p2 = picks.with(&format!("shell:{}", f.name), json!(points));
                if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                    return true;
                }
            }
            false
        }
        "moveface" => {
            // the faces of the body so far that end up as the part's own faces once moved (a draft: the
            // next arm)
            let (d0, r0) = ctx.prefix(choices, picks, &f.name.clone());
            let faces = ctx.body_faces(&d0);
            let flat: Vec<Value> = faces.into_iter().filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null())).collect();
            let (lo, hi) = r0.as_ref().map_or((None, None), |r| (r.lo, r.hi));
            let v0 = r0.as_ref().and_then(|r| r.volume);
            let mut seen: Vec<GeoKey> = Vec::new();
            let options = if f.move_selection.is_empty() {
                face_moves(&f, &flat, lo, hi)
            } else {
                move_face_candidates(&f, ctx.feats, &d0, &flat)
            };
            for opt in options.into_iter().take(8) {
                let p2 = picks.with(&format!("{}:{}", f.kind, f.name), opt);
                let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                if !ok_at(ctx, sh, &r, i) {
                    continue;
                }
                let r = r.unwrap();
                if !sh.reachable(rf.as_ref(), &r, i) {
                    continue;
                }
                if let (Some(v0), Some(v)) = (v0, r.volume) {
                    if v0 != 0.0 && (v - v0).abs() <= SAME * v0.max(1.0) {
                        continue; // it changed nothing: not those faces
                    }
                }
                let key = geometry_key(&r);
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                if step(ctx, sh, i + 1, choices, &p2, r.volume, sink) {
                    return true;
                }
            }
            false
        }
        "draft" => {
            if let Some(d) = &f.draft_record {
                // The record gives the whole draft. Its faces are only looked up when the
                // recorded point is not on the body.
                let mut seen = Vec::new();
                let p2 = picks.with(&format!("draft:{}", f.name), json!([d.points, d.origin, d.pull]));
                if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                    return true;
                }
                if seen.is_empty() {
                    let (prefix, _) = ctx.prefix(choices, picks, &f.name);
                    let faces = ctx.body_faces(&prefix);
                    for opt in recorded_draft_faces(d, ctx.feats, &prefix, &faces) {
                        let p2 = picks.with(&format!("draft:{}", f.name), opt);
                        if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                            return true;
                        }
                    }
                }
                return false;
            }
            if f.draft_selection.is_some() {
                let (prefix, _) = ctx.prefix(choices, picks, &f.name);
                let faces = ctx.body_faces(&prefix);
                let mut seen = Vec::new();
                for opt in planar_draft_candidates(&f, ctx.feats, &prefix, &faces) {
                    let p2 = picks.with(&format!("draft:{}", f.name), opt);
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            // a draft of one face: each flat face of the body so far that meets another flat face
            // at a right angle, tilted about where they meet (the other its neutral plane), pulled
            // either way along the neutral face's normal; first the faces square to the largest
            // flat face (a plate's sides, the faces sketch entities swept, as SolidWorks names
            // both)
            let d0 = ctx.design(choices, picks, None);
            let faces = fillets::body_faces(&d0, ctx.ev);
            let edges = ctx.ev.edges(&d0).and_then(|v| v.as_array().cloned()).unwrap_or_default();
            let meet: HashSet<(String, String)> = edges
                .iter()
                .filter_map(|e| {
                    let p = fillets::split(e.get("name").and_then(Value::as_str)?);
                    (p.len() == 2).then(|| (p[0].clone(), p[1].clone()))
                })
                .collect();
            let flat: Vec<(&str, [f64; 3], &Value, f64)> = faces
                .iter()
                .filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null()))
                .map(|x| (x["name"].as_str().unwrap_or(""), v3(&x["plane_normal"]), &x["point"], x["area"].as_f64().unwrap_or(0.0)))
                .collect();
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let big = flat.iter().max_by(|a, b| a.3.total_cmp(&b.3)).map(|x| x.1);
            let square = |a: [f64; 3]| big.is_some_and(|n| dot(a, n).abs() < 1e-6);
            let mut pairs: Vec<(bool, usize, usize)> = Vec::new();
            for (a, n) in flat.iter().enumerate() {
                for (c, t) in flat.iter().enumerate() {
                    let beside = meet.contains(&(n.0.to_string(), t.0.to_string())) || meet.contains(&(t.0.to_string(), n.0.to_string()));
                    if a != c && beside && dot(n.1, t.1).abs() < 1e-6 {
                        pairs.push((!(square(n.1) && square(t.1)), a, c));
                    }
                }
            }
            pairs.sort_by_key(|p| p.0); // stable
            let mut seen = Vec::new();
            for (_, a, c) in pairs.into_iter().take(16) {
                let (n, t) = (&flat[a], &flat[c]);
                for s in [1.0, -1.0] {
                    let pull: Vec<f64> = n.1.iter().map(|x| round(s * x, 12)).collect();
                    let p2 = picks.with(&format!("draft:{}", f.name), json!({"origin": n.2, "normal": n.1, "face": t.2, "pull": pull}));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "sheetconvert" => {
            // a solid made sheet metal, its faces first cut open along its rip sketches: its
            // bends' edges as SolidWorks names them, or where they weren't read a flat face of it,
            // largest first, with each straight sharp edge it has with another flat face a bend
            // (the faces beyond them its flanges); the sheet inside the solid's faces or outside
            let rip_key = format!("rips:{}", f.name);
            let with_rips;
            let picks: &Picks = if !f.rips.is_empty() && picks.get(&rip_key).is_none() {
                let d = ctx.design(choices, picks, None);
                let faces = fillets::body_faces(&d, ctx.ev);
                let edges = ctx.ev.edges(&d).and_then(|v| v.as_array().cloned()).unwrap_or_default();
                with_rips = picks.with(&rip_key, rip_faces(&d, &faces, &edges, &f.rips));
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    eprintln!("trace: {}: rips {}", f.name, with_rips.get(&rip_key).cloned().unwrap_or_default());
                }
                &with_rips
            } else {
                picks
            };
            let d0 = ctx.design(choices, picks, None);
            let faces = fillets::body_faces(&d0, ctx.ev);
            let edges = ctx.ev.edges(&d0).and_then(|v| v.as_array().cloned()).unwrap_or_default();
            let flat: HashMap<&str, [f64; 3]> = faces
                .iter()
                .filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null()))
                .map(|x| (x["name"].as_str().unwrap_or(""), v3(&x["plane_normal"])))
                .collect();
            let mut by_area: Vec<&Value> = faces.iter().filter(|x| flat.contains_key(x["name"].as_str().unwrap_or(""))).collect();
            by_area.sort_by(|a, b| b["area"].as_f64().unwrap_or(0.0).total_cmp(&a["area"].as_f64().unwrap_or(0.0)));
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let mut seen = Vec::new();
            if !f.edges.is_empty() {
                // its bends' edges as SolidWorks names them, found as a fillet's are; the sheet is
                // every face the bends join to the face it is followed out from
                let mut d = d0.clone();
                if let Some(o) = d.as_object_mut() {
                    o.remove("pending");
                }
                let known = picks.known.clone();
                let mut cands = fillets::candidates(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()), &[]);
                if cands.is_empty() {
                    // (one of them, or a face SolidWorks names, gone: as a fillet's)
                    cands = fillets::candidates_less_one(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()));
                }
                // (a bend runs between two flat faces: no set with an edge of a roll)
                cands.retain(|(es, _)| es.iter().all(|e| fillets::split(&e.1).iter().all(|n| flat.contains_key(n.as_str()))));
                // (and each bend its own edge)
                cands.retain(|(es, _)| es.iter().map(|e| &e.1).collect::<HashSet<_>>().len() == es.len());
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    eprintln!("trace: {}: {} edge sets for its {} bends", f.name, cands.len(), f.edges.len());
                    for (es, _) in &cands {
                        eprintln!("trace:   {}", es.iter().map(|e| e.1.as_str()).collect::<Vec<_>>().join(" ; "));
                    }
                }
                let point: HashMap<&str, &Value> = faces.iter().map(|x| (x["name"].as_str().unwrap_or(""), &x["point"])).collect();
                // the same solid the other way round (the plate on the far side of the solid, its
                // flanges towards the near one) has the same volume, area and box: told apart by
                // its centre of mass, and the one whose flat faces lie in planes the part has
                // faces in is tried first, the others after it, fewest planes missed first
                let mut later: Vec<(usize, Picks, Option<Eval>)> = Vec::new();
                let mut seen_at: Vec<([i64; 3], Vec<GeoKey>)> = Vec::new();
                let mut go = |ctx: &mut Ctx, p2: Picks, r: Option<Eval>, sink: &mut Sink| {
                    let com = r.as_ref().and_then(|e| e.com).map_or([0; 3], |c| c.map(|x| (x * 100.0).round() as i64));
                    let k = seen_at.iter().position(|(c, _)| (0..3).all(|j| (c[j] - com[j]).abs() <= 1)).unwrap_or_else(|| {
                        seen_at.push((com, Vec::new()));
                        seen_at.len() - 1
                    });
                    go_on(ctx, sh, i, choices, p2, r, &mut seen_at[k].1, true, sink)
                };
                for (es, amaps) in cands.into_iter().take(MAX_FILLET_CHOICES) {
                    // the face most of its bends stand on (the sheet is followed out from there:
                    // from a flange instead, a seam can close a ring)
                    let mut count: HashMap<String, usize> = HashMap::new();
                    for e in &es {
                        for n in fillets::split(&e.1) {
                            *count.entry(n).or_default() += 1;
                        }
                    }
                    let Some(face) = count.iter().filter(|(n, _)| point.contains_key(n.as_str())).max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0))).and_then(|(n, _)| point.get(n.as_str()).copied()) else { continue };
                    let bends: Vec<Value> = es.iter().map(|e| e.0.clone()).collect();
                    let amaps = Rc::new(amaps);
                    for dir in ["inside", "outside"] {
                        let mut p2 = picks.with(&format!("convert:{}", f.name), json!({"face": face, "bends": bends, "direction": dir}));
                        p2.known = Some(amaps.clone());
                        let (d, r) = ctx.prefix(choices, &p2, &f.name.clone());
                        if r.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                            continue;
                        }
                        match planes_missed(ctx, &d) {
                            0 => {
                                if go(ctx, p2, r, sink) {
                                    return true;
                                }
                            }
                            m => later.push((m, p2, r)),
                        }
                    }
                }
                later.sort_by_key(|x| x.0); // stable
                for (_, p2, r) in later {
                    if go(ctx, p2, r, sink) {
                        return true;
                    }
                }
                return false;
            }
            // its bends not read: a body bent already (its bends rounded, as an imported sheet's)
            // taken as it is, at the part's sheet metal settings. Where SolidCraft keeps only some
            // of it so (a tenth of the body or more gone: panels it can't follow out to, which
            // SolidWorks keeps), that comes last, after the faces and bends below
            let p2 = picks.with(&format!("convert:{}", f.name), json!({"recognize": true}));
            let (_d, r) = ctx.prefix(choices, &p2, &f.name.clone());
            let lost = matches!((r.as_ref().and_then(|e| e.volume), vol), (Some(a), Some(b)) if a < 0.9 * b);
            let mut later = None;
            if lost {
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    eprintln!("trace: {}: taken as it is, it keeps {:?} of {:?} mm3: tried last", f.name, r.as_ref().and_then(|e| e.volume), vol);
                }
                later = Some((p2, r));
            } else if go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink) {
                return true;
            }
            for face in by_area.into_iter().take(4) {
                let fname = face["name"].as_str().unwrap_or("");
                let mut bends: Vec<Value> = Vec::new();
                for e in &edges {
                    let p = fillets::split(e.get("name").and_then(Value::as_str).unwrap_or(""));
                    if p.len() != 2 || !p.iter().any(|x| x == fname) {
                        continue;
                    }
                    let other = if p[0] == fname { &p[1] } else { &p[0] };
                    let (Some(n0), Some(n1)) = (flat.get(fname), flat.get(other.as_str())) else { continue };
                    let (a, b) = (v3(&e["start"]), v3(&e["end"]));
                    let chord = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
                    let len = e["length"].as_f64().unwrap_or(0.0);
                    if (chord - len).abs() <= 1e-6 * len.max(1.0) && dot(*n0, *n1).abs() < 1.0 - 1e-9 {
                        bends.push(e["mid"].clone());
                    }
                }
                if bends.is_empty() {
                    continue;
                }
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    eprintln!("trace: {}: fixed {fname} at {}, bends {}", f.name, face["point"], Value::Array(bends.clone()));
                }
                for dir in ["inside", "outside"] {
                    let p2 = picks.with(&format!("convert:{}", f.name), json!({"face": face["point"], "bends": bends, "direction": dir}));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            if let Some((p2, r)) = later {
                return go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink);
            }
            false
        }
        "sheetbase" | "sheettab" => {
            // a tab that would go before the solid copy, past rounds made on the copy: as a block
            // after them first (before them its corners are new ones for the rounds, which then
            // mostly fail, and slowly)
            let mut as_block = false;
            if f.kind == "sheettab" && picks.v.contains_key(&format!("early:{}", f.name)) && !ctx.late() {
                let copied = sh.order[..i].iter().rposition(|x| picks.get(&format!("solid:{}", x.name)).is_some_and(|v| !v.is_null()));
                if copied.is_some_and(|k| sh.order[k..i].iter().any(|x| x.kind == "fillet")) {
                    as_block = true;
                    let p0 = picks.with(&format!("sheet:{}", f.name), json!([]));
                    if tab_as_block(ctx, sh, i, choices, &p0, sink) {
                        return true;
                    }
                }
            }
            // a plate: its thickness to either side of the sketch; an open contour: its depth one
            // way, the other or both ways, with the sheet on either side of the chain or across it
            let closed = ctx
                .by_fname(f.profile.as_deref().unwrap_or(""))
                .and_then(|x| x.sketch.as_ref())
                .is_some_and(|sk| !design::profile_loops(sk).is_empty());
            let mut options: Vec<Value> = Vec::new();
            if f.kind == "sheettab" {
                options.push(json!([]));
                // outlines on faces of their own (in one plane): a tab for each, where SolidCraft
                // found one of them off the face it took for them all
                if ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|x| x.sketch.as_ref()).is_some_and(|sk| design::profile_loops(sk).len() > 1) {
                    let p1 = picks.with(&format!("sheet:{}", f.name), json!([]));
                    let (_d, r) = ctx.prefix(choices, &p1, &f.name);
                    if r.is_some_and(|e| e.errors.iter().any(|m| m.contains("must touch or overlap the outline"))) {
                        options.push(json!(["split"]));
                    }
                }
            } else if closed {
                options.extend([json!([false]), json!([true]), json!([false, "all"]), json!([true, "all"])]);
            } else {
                for ext in ["symmetric", "positive", "negative", "symmetric_each"] {
                    for side in ["side1", "side2", "center"] {
                        options.push(json!([ext, side]));
                    }
                }
            }
            // the sheet's thickness as read first, then the other one the file states (a match
            // keeps the thickness it was built with)
            let ri = ctx.feats.iter().position(|x| x.kind == "sheetrule");
            let thick0 = ri.and_then(|r| ctx.feats[r].thin_mm);
            let mut thicks = vec![thick0];
            if f.kind == "sheetbase" {
                if let Some(alt) = ri.and_then(|r| ctx.feats[r].alt_thin_mm) {
                    thicks.push(Some(alt));
                }
            }
            // a tab whose sketch, moved along its plane, has more of its lines on edges of the
            // part's own solid than where it is (the origin the file gives a sketch on a face can
            // be off along the face, and the tab may still build there, on the wrong end of a
            // wall): moved there first
            if f.kind == "sheettab" && !ctx.late() {
                let prof = f.profile.clone().unwrap_or_default();
                let k = ctx.planes.get(&prof).copied().unwrap_or(0);
                let (here, moves) = tab_shifts(ctx, &prof, k);
                let mut seen = Vec::new();
                for (s, _) in moves.into_iter().filter(|(_, n)| *n > here) {
                    for o in &options {
                        let p2 = picks.with(&format!("sheet:{}", f.name), o.clone()).with(&format!("shift:{prof}"), json!(s));
                        if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                            return true;
                        }
                    }
                }
            }
            for t in thicks {
                if let Some(r) = ri {
                    ctx.feats[r].thin_mm = t;
                }
                // a plate on either side of its sketch has the same volume: first the one whose
                // box shares more of its sides with the part's, then the one with fewer of its
                // flat faces in planes the part has no face in, facing the same way (a plate with
                // walls folded up all round shares no side with the part's box either way, and the
                // wrong one builds until a tab misses its wall by the sheet's thickness)
                let rf = ctx.rf.clone();
                let mut ranked: Vec<((std::cmp::Reverse<usize>, usize), Picks)> = options
                    .iter()
                    .map(|o| {
                        let p2 = picks.with(&format!("sheet:{}", f.name), o.clone());
                        let (d, r) = ctx.prefix(choices, &p2, &f.name);
                        let missed = match &r {
                            Some(e) if f.kind == "sheetbase" && e.errors.is_empty() => planes_missed(ctx, &d),
                            _ => 0,
                        };
                        ((std::cmp::Reverse(box_sides_shared(rf.as_ref(), r.as_ref())), missed), p2)
                    })
                    .collect();
                ranked.sort_by_key(|(s, _)| *s); // stable
                let mut seen = Vec::new();
                for (_s, p2) in ranked {
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            if let Some(r) = ri {
                ctx.feats[r].thin_mm = thick0;
            }
            // a tab filling where a cut took a bend away, on past the bend: SolidCraft has no flat
            // pattern for it; as a block as thick as the sheet on a solid copy of it. The same for
            // one that was put before the solid copy and builds nothing there (it fills what a
            // cut on the copy takes away)
            if f.kind == "sheettab" && !as_block && !ctx.late() {
                let p0 = picks.with(&format!("sheet:{}", f.name), json!([]));
                let (_d, r0) = ctx.prefix(choices, &p0, &f.name);
                let moved = picks.v.contains_key(&format!("early:{}", f.name));
                if r0.is_some_and(|e| !e.errors.is_empty() && (moved || e.errors.iter().any(|m| m.contains("not supported yet: a tab that fills where a cut took a bend away")))) {
                    if tab_as_block(ctx, sh, i, choices, &p0, sink) {
                        return true;
                    }
                }
            }
            // a tab that doesn't build on the plane the search gave its sketch (a plane turned
            // half round comes late in the search's plane sets, and a tab a cut later trims
            // reaches past the part's box on the right one): its sketch's other planes, here
            if f.kind == "sheettab" && !ctx.late() {
                let prof = f.profile.clone().unwrap_or_default();
                let n = ctx.by_fname(&prof).and_then(|x| x.sketch.as_ref()).map_or(1, |s| s.planes.len());
                let kept = ctx.planes.get(&prof).copied();
                let p0 = picks.with(&format!("sheet:{}", f.name), json!([]));
                let (_d, r0) = ctx.prefix(choices, &p0, &f.name);
                if r0.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                    let mut seen = Vec::new();
                    for k in (0..n).filter(|k| Some(*k) != kept && (kept.is_some() || *k != 0)) {
                        ctx.planes.insert(prof.clone(), k);
                        let (_d, r) = ctx.prefix(choices, &p0, &f.name);
                        if r.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                            continue;
                        }
                        if go_on(ctx, sh, i, choices, p0.clone(), r, &mut seen, true, sink) {
                            return true;
                        }
                        if ctx.late() {
                            break;
                        }
                    }
                    // nor there: the sketch moved in its plane, so that its lines lie on edges
                    // of the part's own solid (the origin the file gives a sketch on a face can be
                    // off along the face)
                    for k in 0..n {
                        if ctx.late() {
                            break;
                        }
                        ctx.planes.insert(prof.clone(), k);
                        for (s, _) in tab_shifts(ctx, &prof, k).1 {
                            let p1 = p0.with(&format!("shift:{prof}"), json!(s));
                            let (_d, r) = ctx.prefix(choices, &p1, &f.name);
                            if r.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                                continue;
                            }
                            if go_on(ctx, sh, i, choices, p1, r, &mut seen, true, sink) {
                                return true;
                            }
                            if ctx.late() {
                                break;
                            }
                        }
                    }
                    match kept {
                        Some(k) => ctx.planes.insert(prof, k),
                        None => ctx.planes.remove(&prof),
                    };
                    // nor on any of them, the bend in its way: as a block too
                    if seen.is_empty() && r0.is_some_and(|e| e.errors.iter().any(|m| m.contains("the tab reaches into a bend"))) && tab_as_block(ctx, sh, i, choices, &p0, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "sheetfold" => {
            // a sketched bend: its sketch on each of its planes whose line lies on a face of the
            // sheet (the search's plane sets leave it out); then the way it folds, the side that
            // stays and where the line sits in the bend, those that leave the solid sharing more
            // sides of the part's box first
            let mut options: Vec<Value> = Vec::new();
            for pos in ["centerline", "start", "end", "mould"] {
                for stays in ["left", "right"] {
                    for flip in [false, true] {
                        options.push(json!([pos, stays, flip]));
                    }
                }
            }
            let rf = ctx.rf.clone();
            let prof = f.profile.clone().unwrap_or_default();
            let n_planes = ctx.by_fname(&prof).and_then(|x| x.sketch.as_ref()).map_or(1, |s| s.planes.len().max(1));
            let kept = ctx.planes.get(&prof).copied();
            let mut seen = Vec::new();
            for k in 0..n_planes {
                ctx.planes.insert(prof.clone(), k);
                // a line on no face of the sheet (the sketch on another plane) is so every way
                let (_d, r0) = ctx.prefix(choices, &picks.with(&format!("fold:{}", f.name), options[0].clone()), &f.name);
                if r0.as_ref().is_none_or(|e| e.errors.iter().any(|m| m.contains("must lie on a flat face"))) {

                    continue;
                }
                // (a wall folded up or down shares the same sides where its height is cut later:
                // then the one that reaches less past the part's box)
                let mut ranked: Vec<((std::cmp::Reverse<usize>, i64), Picks)> = options
                    .iter()
                    .map(|o| {
                        let p2 = picks.with(&format!("fold:{}", f.name), o.clone());
                        let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                        let r = r.filter(|e| e.errors.is_empty());
                        let s = if r.is_some() { box_sides_shared(rf.as_ref(), r.as_ref()) } else { 0 };
                        ((std::cmp::Reverse(s), reach_past(rf.as_ref(), r.as_ref())), p2)
                    })
                    .collect();
                ranked.sort_by_key(|(s, _)| *s); // stable
                for (_s, p2) in ranked {
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
                if ctx.late() {
                    break;
                }
            }
            match kept {
                Some(k) => ctx.planes.insert(prof, k),
                None => ctx.planes.remove(&prof),
            };
            false
        }
        "loft" | "loftcut" => {
            // (ruled from section to section where the guides run so, following the guides as
            // rails, then without them)
            let mut built = false;
            if f.section_face.is_some() {
                let d = ctx.design(choices, picks, Some(&f.name));
                for face in loft_face_points(ctx, &f, &d) {
                    if ctx.late() { break; }
                    let p2 = picks.with(&format!("loftface:{}", f.name), face);
                    if try_pick(ctx, sh, i, choices, p2, &mut Vec::new(), true, sink) { return true; }
                }
                return false;
            }
            for way in ["ruled", "rails", "plain"] {
                if way != "plain" && f.guides.is_empty() { continue; }
                if way == "ruled" && f.sections.len() < 3 { continue; }
                let p2 = picks.with(&format!("loft:{}", f.name), json!(way));
                let mut seen = Vec::new();
                if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) { return true; }
                built |= !seen.is_empty();
            }
            // it never built: its sections may be on other frames the file gives their
            // sketches, tried together here before the outer search gets to them
            let retry = format!("plane_retry:{}", f.name);
            if built || picks.get(&retry).is_some() { return false; }
            let own: Vec<(String, usize)> = f.sections.iter()
                .filter(|s| !sh.order[..i].iter().any(|x| x.profile.as_ref() == Some(*s)))
                .filter_map(|s| ctx.by_fname(s).and_then(|x| x.sketch.as_ref()).map(|sk| (s.clone(), sk.planes.len().max(1))))
                .collect();
            let before: Vec<Option<usize>> = own.iter().map(|(s, _)| ctx.planes.get(s).copied()).collect();
            for set in Product::new(own.iter().map(|x| x.1).collect()).take(64) {
                if ctx.late() { break; }
                for ((s, _), &k) in own.iter().zip(&set) { ctx.planes.insert(s.clone(), k); }
                let way = if f.guides.is_empty() { "plain" } else { "rails" };
                let p2 = picks.with(&retry, json!(set.clone())).with(&format!("loft:{}", f.name), json!(way));
                let found = try_pick(ctx, sh, i, choices, p2, &mut Vec::new(), true, sink);
                for ((s, _), old) in own.iter().zip(&before) {
                    if let Some(old) = old { ctx.planes.insert(s.clone(), *old); } else { ctx.planes.remove(s); }
                }
                if found { return true; }
            }
            false
        }
        "sweep" | "sweepcut" => {
            if f.helix.is_some() {
                // Opposite hands can share volume, area and bounds. Keep each until the shape gate.
                for (sign, clockwise) in [(-1, false), (-1, true), (1, false), (1, true)] {
                    if ctx.late() { return false; }
                    let p2 = picks.with(&format!("helix:{}", f.name), json!([sign, clockwise]));
                    if try_pick(ctx, sh, i, choices, p2, &mut Vec::new(), true, sink) { return true; }
                }
                return false;
            }
            let mut seen = Vec::new();
            // (merged into the body it touches, then as a body of its own)
            for apart in [false, true] {
                if apart && (f.kind != "sweep" || i == 0) { break; }
                for swap in [false, true] {
                    let mut p2 = picks.with(&format!("swap:{}", f.name), json!(swap));
                    if apart { p2 = p2.with(&format!("apart:{}", f.name), json!(true)); }
                    // (the two ways have one volume and box, told apart by their area alone)
                    let mut own = Vec::new();
                    if try_pick(ctx, sh, i, choices, p2, if apart { &mut own } else { &mut seen }, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "deletebody" => {
            // the bodies so far, each one removed (delete), or all but one (keep)
            let Some(prev) = i.checked_sub(1).map(|k| sh.order[k].name.clone()) else { return false };
            let (_d, r0) = ctx.prefix(choices, picks, &prev);
            let names: Vec<String> = r0.map(|e| e.names).unwrap_or_default();
            let mut sets: Vec<Vec<String>> = names.iter().map(|n| vec![n.clone()]).collect();
            if names.len() > 2 {
                sets.extend(names.iter().map(|k| names.iter().filter(|n| *n != k).cloned().collect()));
            }
            // (then the pieces a split or surface cut left, all of them: one cut can leave several)
            let offcuts: Vec<String> = names.iter().filter(|n| n.contains("(1)")).cloned().collect();
            if offcuts.len() > 1 && !sets.contains(&offcuts) {
                sets.push(offcuts);
            }
            let mut seen = Vec::new();
            for s in sets {
                let p2 = picks.with(&format!("delete:{}", f.name), json!(s));
                if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                    return true;
                }
            }
            false
        }
        "combine" => {
            // as many bodies as there are so far: all of them, joined, or all the others cut from
            // one (as SolidWorks said, where that is read)
            let Some(prev) = i.checked_sub(1).map(|k| sh.order[k].name.clone()) else { return false };
            let (_d, r0) = ctx.prefix(choices, picks, &prev);
            let names: Vec<String> = r0.map(|e| e.names).unwrap_or_default();
            if names.len() < 2 || names.len() != f.combine_bodies.len() {
                return false;
            }
            let mut seen = Vec::new();
            for op in ["join", "cut"].into_iter().filter(|op| f.combine.is_none_or(|said| said == *op)) {
                for target in names.iter().take(if op == "join" { 1 } else { names.len() }) {
                    let tools: Vec<&String> = names.iter().filter(|n| *n != target).collect();
                    let p2 = picks.with(&format!("combine:{}", f.name), json!({"target": target, "tools": tools, "op": op}));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "thicken" => {
            // a closed surface's volume taken out of a solid, or added to it: each body there is
            // so far (up to the surface imported before it) as the one it works on, each other as
            // the surface
            let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
            let Some(upto) = ctx.feats[..at].iter().rev().find(|x| x.kind != "absorbed" && x.kind != "sketch" && x.kind != "plane").map(|x| x.name.clone()) else {
                return false;
            };
            let (_d, r0) = ctx.prefix(choices, picks, &upto);
            let names: Vec<String> = r0.map(|e| e.names).unwrap_or_default();
            let mut seen = Vec::new();
            for op in ["cut", "join"] {
                for target in &names {
                    for tool in names.iter().filter(|n| *n != target) {
                        let p2 = picks.with(&format!("thicken:{}", f.name), json!({"target": target, "tool": tool, "op": op}));
                        if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        "scale" => {
            // about the origin, the centre of mass or the middle of the box of the solid so far
            let mut origins: Vec<Value> = vec![json!([0.0, 0.0, 0.0])];
            // every body so far is scaled
            let mut bodies: Vec<String> = Vec::new();
            // (the feature before it: an imported body is none of the search's own steps)
            let prev = ctx.feats.iter().position(|x| x.name == f.name).and_then(|at| at.checked_sub(1)).map(|at| ctx.feats[at].name.clone());
            if let Some(prev) = prev {
                if let (_, Some(r0)) = ctx.prefix(choices, picks, &prev) {
                    bodies = r0.names.clone();
                    if let Some(c) = r0.com {
                        origins.push(json!(c));
                    }
                    if let (Some(lo), Some(hi)) = (r0.lo, r0.hi) {
                        origins.push(json!([0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0)));
                    }
                }
            }
            let mut seen: Vec<GeoKey> = Vec::new();
            let mut boxes: Vec<Vec<i64>> = Vec::new();
            for o in origins {
                let p2 = picks.with(&format!("scale:{}", f.name), o).with(&format!("scalebodies:{}", f.name), json!(bodies));
                let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                if !ok_at(ctx, sh, &r, i) {
                    continue;
                }
                let r = r.unwrap();
                if !sh.reachable(rf.as_ref(), &r, i) {
                    continue;
                }
                let bx: Vec<i64> = r.lo.iter().flat_map(|a| a.iter().map(|x| k6(Some(*x)))).collect();
                let key = geometry_key(&r);
                if seen.iter().zip(&boxes).any(|(s, b)| *s == key && *b == bx) {
                    continue;
                }
                seen.push(key);
                boxes.push(bx);
                if step(ctx, sh, i + 1, choices, &p2, r.volume, sink) {
                    return true;
                }
            }
            false
        }
        "rib" => {
            // which way the wall fills, and whether the ends run on to the body; which side of its
            // sketch it lies on only where its record doesn't say, or doesn't fit the plane tried
            let mut seen = Vec::new();
            let mut built = false;
            for side in [None, Some(0), Some(1), Some(-1)] {
                if (side.is_none() && f.rib.is_none()) || (side.is_some() && f.rib.is_some() && built) {
                    continue;
                }
                // (a drafted wall may lean either way: its record doesn't say)
                let leans: &[bool] = if f.draft_deg.is_some() { &[false, true] } else { &[false] };
                let ways = [(false, true), (true, true), (false, false), (true, false)];
                for ((flip, extend), lean) in leans.iter().flat_map(|&n| ways.map(move |w| (w, n))) {
                    let p2 = picks.with(&format!("rib:{}", f.name), json!([flip, extend, side, lean]));
                    let (d, r) = ctx.prefix(choices, &p2, &f.name);
                    if !d["features"].as_array().is_some_and(|a| a.iter().any(|g| g["name"] == json!(f.name))) {
                        break;
                    }
                    built = true;
                    // (a rib that adds nothing isn't one)
                    if r.as_ref().and_then(|e| e.volume).zip(vol).is_some_and(|(now, before)| now <= before * (1.0 + 1e-9)) {
                        continue;
                    }
                    if go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "dome" => {
            // on a flat face (the area decides its radius)
            let d0 = ctx.design(choices, picks, None);
            let faces = ctx.body_faces(&d0);
            let mut seen = Vec::new();
            for face in &faces {
                let Some(n) = face.get("plane_normal").filter(|n| !n.is_null()) else { continue };
                let n = v3(n);
                let c = face["centroid"].clone();
                let r = (face["area"].as_f64().unwrap_or(0.0) / std::f64::consts::PI).sqrt();
                for sgn in [1.0, -1.0] {
                    let nn = [sgn * n[0], sgn * n[1], sgn * n[2]];
                    let p2 = picks.with(&format!("dome:{}", f.name), json!([c, nn, r]));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "pattern" => {
            let solid: Vec<&Feature> = sh.order[..i].iter().filter(|x| ["boss", "cut", "revolve", "revcut", "surface_thicken", "hole", "fillet", "chamfer"].contains(&x.kind.as_str())).collect();
            let last_boss = solid.iter().enumerate().filter(|(_, x)| x.kind == "boss" || x.kind == "revolve").map(|(k, _)| k).max().unwrap_or(0);
            let names = |s: &[&Feature]| s.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
            let sets = [names(&solid[solid.len().saturating_sub(1)..]), names(&solid[(last_boss + 1).min(solid.len())..]), names(&solid[last_boss.min(solid.len())..])];
            let mut whats: Vec<Vec<String>> = Vec::new();
            for (k, s) in sets.iter().enumerate() {
                if !s.is_empty() && !sets[..k].contains(s) {
                    whats.push(s.clone());
                }
            }
            // then an earlier cut or hole of its own (two patterns, each of one of two holes), the
            // last four, and those cuts and holes without the rounds between them
            let after: Vec<&Feature> = solid[(last_boss + 1).min(solid.len())..].iter().copied().filter(|x| ["cut", "revcut", "hole"].contains(&x.kind.as_str())).collect();
            let mut more: Vec<Vec<String>> = after.iter().rev().take(4).map(|x| vec![x.name.clone()]).collect();
            if after.len() > 1 {
                more.push(names(&after));
            }
            for s in more {
                if !whats.contains(&s) {
                    whats.push(s);
                }
            }
            // right after a mirror: what it mirrors and the mirror with it first (a cut on one
            // side, mirrored to the other, then the pair repeated)
            if let (Some(m), Some(first)) = (i.checked_sub(1).map(|k| &sh.order[k]).filter(|x| x.kind == "mirror"), whats.first().cloned()) {
                let mut s = first;
                s.push(m.name.clone());
                whats.insert(0, s);
            }
            // what its record says it repeats comes before all of them
            if let Some(s) = sources(&f, &sh.order[..i]) {
                // (a mirror or pattern among them repeats what it copies with it)
                let all = with_originals(&s, &sh.order[..i]);
                whats.retain(|w| *w != s && *w != all);
                whats.insert(0, s.clone());
                if all != s {
                    whats.insert(0, all);
                }
            }
            let pt = &f.pattern;
            let num = |k: &str| pt.get(k).and_then(Value::as_f64);
            let mut pats: Vec<Value> = Vec::new();
            let int_repr = |x: f64| format!("{}", x.trunc() as i64);
            if pt.get("kind").and_then(Value::as_str) == Some("sketch") {
                let grid_sketch = pt.get("grid_sketch").and_then(Value::as_str);
                let choice = grid_sketch.and_then(|name| ctx.planes.get(name).copied()).unwrap_or(0);
                if let Some(pattern) = grid_sketch.and_then(|name| ctx.by_fname(name))
                    .and_then(|f| f.sketch.as_ref()).and_then(|sk| sketch_pattern_candidate(pt, sk, choice))
                {
                    pats.push(pattern);
                }
            } else if pt.get("kind").and_then(Value::as_str) == Some("linear") {
                let all_axes: [[f64; 3]; 6] = [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0]];
                // a row of holes or cut-outs lies in the plane of the sketch they're cut from: the
                // axes along its normal are left out (all of them where the plane isn't known)
                let normal: Option<[f64; 3]> = whats.first().and_then(|w| w.iter().rev().find(|s| ctx.by_fname(s).is_some_and(|x| x.profile.is_some())).or(w.last())).and_then(|seed| {
                    let sf = ctx.by_fname(seed)?;
                    let sk_f = ctx.by_fname(sf.profile.as_deref()?)?;
                    let sk = sk_f.sketch.as_ref()?;
                    let pl = sk.planes.get(ctx.planes.get(&sk_f.name).copied().unwrap_or(0).min(sk.planes.len().saturating_sub(1)))?;
                    Some(pl.0 .0[2])
                });
                let axes: Vec<[f64; 3]> = all_axes
                    .iter()
                    .copied()
                    .filter(|a| normal.is_none_or(|n| (a[0] * n[0] + a[1] * n[1] + a[2] * n[2]).abs() < 0.5))
                    .collect();
                let mut axes: Vec<[f64; 3]> = if axes.is_empty() { all_axes.to_vec() } else { axes };
                // a cut repeated through the part's depth runs along that normal: those last
                axes.extend(all_axes.iter().filter(|a| !axes.contains(a)).copied().collect::<Vec<_>>());
                // a curve-driven pattern along one straight line: that line's way, either way
                let axes: Vec<[f64; 3]> = match &f.path {
                    Some(path) => ctx
                        .by_fname(path)
                        .and_then(|x| x.sketch.as_ref())
                        .map(|sk| crate::features::straight_pattern_directions(sk, ctx.planes.get(path).copied().unwrap_or(0)))
                        .unwrap_or_default(),
                    None => axes,
                };
                let mut both_ways: Vec<Value> = Vec::new();
                for &a in &axes {
                    let p = json!({"type": "rectangular", "dir1": a, "count1": int_repr(num("count1").unwrap_or(0.0)), "spacing1": repr(num("spacing1").unwrap_or(0.0))});
                    if num("count2").is_some_and(|c| c != 0.0) && num("spacing2").is_some_and(|s| s != 0.0) {
                        for &a2 in &axes {
                            // across the first direction, or back along it (a row both ways from
                            // the seed: seen on hole rows in sheet metal parts), that after all
                            // the grids, so a grid comes first where both change the solid as much
                            let d = a[0] * a2[0] + a[1] * a2[1] + a[2] * a2[2];
                            if d.abs() < 1e-9 || (d + 1.0).abs() < 1e-9 {
                                let mut q = p.clone();
                                q["dir2"] = json!(a2);
                                q["count2"] = json!(int_repr(num("count2").unwrap()));
                                q["spacing2"] = json!(repr(num("spacing2").unwrap()));
                                if d.abs() < 1e-9 { pats.push(q) } else { both_ways.push(q) }
                            }
                        }
                    } else {
                        pats.push(p);
                    }
                }
                pats.extend(both_ways);
                // Keep the existing choices first. A common recorded source
                // frame adds at most two directions and their reverses.
                let frame = source_pattern_axes(&f, ctx.feats, &sh.order[..i], &ctx.planes);
                let in_axes = |a: &[f64; 3]| axes.iter().any(|b| same_pattern_axis(a, b));
                let mut back = Vec::new();
                for &a in &frame {
                    let p = json!({"type": "rectangular", "dir1": a, "count1": int_repr(num("count1").unwrap_or(0.0)), "spacing1": repr(num("spacing1").unwrap_or(0.0))});
                    if num("count2").is_some_and(|c| c != 0.0) && num("spacing2").is_some_and(|s| s != 0.0) {
                        for &a2 in &frame {
                            if in_axes(&a) && in_axes(&a2) { continue; }
                            let d = dot(&a, &a2);
                            if d.abs() < 1e-9 || (d + 1.0).abs() < 1e-9 {
                                let mut q = p.clone();
                                q["dir2"] = json!(a2);
                                q["count2"] = json!(int_repr(num("count2").unwrap()));
                                q["spacing2"] = json!(repr(num("spacing2").unwrap()));
                                if d.abs() < 1e-9 { pats.push(q) } else { back.push(q) }
                            }
                        }
                    } else if !in_axes(&a) {
                        pats.push(p);
                    }
                }
                pats.extend(back);
                // (the copies the file leaves out, those within the counts)
                let (n1, n2) = (num("count1").unwrap_or(0.0), num("count2").unwrap_or(1.0).max(1.0));
                let skip: Vec<Value> = skipped(&f).into_iter().filter(|(i, j)| (*i as f64) < n1 && (*j as f64) < n2).map(|(i, j)| json!([[0, i, j]])).collect();
                if !skip.is_empty() {
                    for p in pats.iter_mut() {
                        p["skip"] = json!(skip);
                    }
                }
                // (each set of copies once)
                let mut at: Vec<Vec<[i64; 3]>> = Vec::new();
                pats.retain(|p| match design::copies_at(p) {
                    Some(c) if at.contains(&c) => false,
                    Some(c) => {
                        at.push(c);
                        true
                    }
                    None => true,
                });
            } else if pt.get("kind").and_then(Value::as_str) == Some("path") {
                // Each disconnected component is a separate candidate chain. The pattern record
                // names the sketch but SolidWorks' path feature selects only one component.
                let chains = f.path.as_ref().and_then(|path| ctx.by_fname(path)).and_then(|x| x.sketch.as_ref())
                    .map(|sk| curve_pattern_paths(sk, num("count1").unwrap_or(0.0), num("spacing1").unwrap_or(0.0))).unwrap_or_default();
                for (chain, spacing) in chains {
                    for (flip, orientation) in [(false, "path"), (true, "path"), (false, "identical"), (true, "identical")] {
                        let mut p = json!({"type": "path", "count": format!("{}", num("count1").unwrap_or(0.0).trunc() as i64),
                                           "spacing": repr(spacing), "from_seed": true, "follow_frame": true, "orientation": orientation,
                                           "path_curves": chain});
                        if flip { p["flip"] = json!(true); }
                        pats.push(p);
                    }
                }
            } else {
                let d0 = ctx.design(choices, picks, None);
                let faces = ctx.body_faces(&d0);
                let mut lines: Vec<([f64; 3], [f64; 3])> =
                    faces.iter().filter_map(|c| c.get("cylinder").filter(|v| !v.is_null()).map(|cy| (v3(&cy["origin"]), v3(&cy["axis"])))).collect();
                lines.extend([([0.0; 3], [1.0, 0.0, 0.0]), ([0.0; 3], [0.0, 1.0, 0.0]), ([0.0; 3], [0.0, 0.0, 1.0])]);
                let n = num("count1").unwrap_or(0.0).trunc() as i64;
                let ang = num("angle").unwrap_or(0.0);
                let mut totals = vec![ang];
                if ang * (n - 1) as f64 <= 360.0 && n > 1 && ang < 360.0 {
                    totals.push(ang * (n - 1) as f64);
                }
                for (o, a) in &lines {
                    for tot in &totals {
                        let pc = json!({"type": "circular", "origin": o.map(|c| round(c, 9)), "axis": a.map(|c| round(c, 12)), "count": n.to_string(), "angle": format!("{} deg", g(*tot))});
                        if !pats.contains(&pc) {
                            pats.push(pc);
                        }
                    }
                }
                // (and with the copies the file leaves out, after them: such a record in a
                // circular pattern was seen where all the copies are there)
                let skip: Vec<Value> = skipped(&f).into_iter().filter(|(i, _)| *i < n).map(|(i, _)| json!([[0, i, 0]])).collect();
                if !skip.is_empty() {
                    let with: Vec<Value> = pats.iter().map(|p| {
                        let mut q = p.clone();
                        q["skip"] = json!(skip);
                        q
                    }).collect();
                    pats.extend(with);
                }
            }
            // a pattern whose copies leave the solid as it was has missed (a row across the
            // part, off its side): the others first, those whose copies change the most first (a
            // row both ways along the part before one way and off it), and the first that
            // changes nothing only when none built
            let mut seen = Vec::new();
            let mut unchanged: Option<(Picks, Option<Eval>)> = None;
            let mut solid_later: Vec<Picks> = Vec::new();
            // as its record places it, before the ways that are only tried
            let recorded = recorded_patterns(&f);
            let tiers = [&recorded, &pats];
            for (pats, what) in tiers.iter().filter(|t| !t.is_empty()).flat_map(|t| whats.iter().map(move |w| (*t, w))) {
                let mut built: Vec<(f64, Picks, Option<Eval>, bool)> = Vec::new();
                // (a row of cuts longer than the body it cuts has most of its copies off it)
                let cuts = what.iter().all(|w| sh.order[..i].iter().any(|x| x.name == *w && ["cut", "revcut", "hole"].contains(&x.kind.as_str())));
                let body = if cuts && i > 0 { ctx.prefix(choices, picks, &sh.order[i - 1].name).1 } else { None };
                // (rounds repeated with the rest take long, most of all where they fail: the rows
                // told apart without them)
                let round = |w: &String| sh.order[..i].iter().any(|x| x.name == *w && (x.kind == "fillet" || x.kind == "chamfer"));
                let rounds = what.iter().any(round) && !what.iter().all(round);
                let own_rounds = format!("rounds:{}", f.name);
                let only_rounds = what.iter().all(round);
                for p in pats.iter().take(if pats.first().is_some_and(|p| p["type"] == "path") { 64 } else { 40 }) {
                    let p2 = picks.with(&format!("pattern:{}", f.name), json!([p, what]));
                    let p2 = if rounds { p2.with(&own_rounds, json!("none")) } else { p2 };
                    let (mut p2, mut r) = copies_that_add(ctx, choices, p2, &f.name);
                    if let Some(p3) = on_solid(ctx, &f, &p2, &r) {
                        solid_later.push(p3);
                    }
                    // rounds alone whose copies fall on each other: each edge they reach, once
                    if only_rounds && p["type"] == "circular" && r.as_ref().is_some_and(|e| !e.errors.is_empty()) {
                        let p3 = p2.with(&own_rounds, json!("edges"));
                        let r3 = ctx.prefix(choices, &p3, &f.name).1;
                        if r3.as_ref().is_some_and(|e| e.errors.is_empty()) {
                            (p2, r) = (p3, r3);
                        }
                    }
                    // a row both ways SolidCraft fails on: as two rows
                    let back = (0..3).map(|k| p["dir1"][k].as_f64().unwrap_or(0.0) * p["dir2"][k].as_f64().unwrap_or(0.0)).sum::<f64>() < -0.5;
                    if back && r.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                        let (p3, r3) = copies_that_add(ctx, choices, p2.with(&format!("split:{}", f.name), json!(true)), &f.name);
                        if r3.as_ref().is_some_and(|e| e.errors.is_empty()) {
                            (p2, r) = (p3, r3);
                        }
                    }
                    let change = match (vol, r.as_ref().filter(|e| e.errors.is_empty())) {
                        (Some(vol), Some(e)) => (e.volume.unwrap_or(0.0) - vol).abs(),
                        _ => f64::INFINITY,
                    };
                    if change <= SAME * vol.unwrap_or(0.0).max(1.0) {
                        if unchanged.is_none() {
                            unchanged = Some((p2, r));
                        }
                        continue;
                    }
                    built.push((change, p2, r, row_outgrows(p, body.as_ref())));
                }
                // (copies past the part's box after all that stay within it)
                built.sort_by_cached_key(|b| (b.3, reach_past(rf.as_ref(), b.2.as_ref()) > 50, std::cmp::Reverse((b.0.min(1e12) * 1e3) as i64)));
                // of the ways a record leaves open (which way round), the one whose copies have
                // the most edges the part itself has, first
                if (std::ptr::eq(pats, &recorded) || built.iter().any(|b| b.1.get(&format!("pattern:{}", f.name)).is_some_and(|p| p[0]["type"] == "path"))) && built.len() > 1 {
                    load_ref_edges(ctx);
                    let own = edge_places(ctx.ref_edges.as_deref().unwrap_or(&[]), &ctx.ref_edge_lengths);
                    built.sort_by_cached_key(|b| {
                        let d = ctx.design(choices, &b.1, Some(&f.name));
                        let all = ctx.ev.edges(&d).and_then(|v| v.as_array().cloned()).unwrap_or_default();
                        let (edges, lengths) = reference_edge_data(&all);
                        std::cmp::Reverse(edges_in_common(&edge_places(&edges, &lengths), &own))
                    });
                }
                if ctx.by_surfaces && built.len() > 1 {
                    built.sort_by_cached_key(|b| {
                        let d = ctx.design(choices, &b.1, Some(&f.name));
                        surfaces_off(ctx, &d)
                    });
                    built.truncate(BY_SURFACES_WAYS);
                }
                for (_, p2, r, _) in built {
                    if !rounds {
                        if go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink) {
                            return true;
                        }
                        continue;
                    }
                    if r.is_none_or(|e| !e.errors.is_empty()) {
                        continue;
                    }
                    // with them, by SolidCraft's own pattern, or put down on the copies after it
                    // (on sheet metal that first: there the pattern fails on them, and slowly)
                    let sheet = ctx.feats.iter().any(|x| x.kind == "sheetrule");
                    for how in if sheet { ["own", "with"] } else { ["with", "own"] } {
                        let p1 = if how == "with" { p2.with(&own_rounds, Value::Null) } else { p2.with(&own_rounds, json!(how)) };
                        let r1 = ctx.prefix(choices, &p1, &f.name).1;
                        if r1.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                            continue;
                        }
                        if go_on(ctx, sh, i, choices, p1, r1, &mut seen, true, sink) {
                            return true;
                        }
                        break;
                    }
                }
            }
            // (copies of cuts SolidCraft refused on the sheet: on a solid copy of it)
            for p3 in solid_later {
                if try_pick(ctx, sh, i, choices, p3, &mut seen, true, sink) {
                    return true;
                }
                if ctx.late() {
                    break;
                }
            }
            if seen.is_empty() {
                if let Some((p2, r)) = unchanged {
                    return go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink);
                }
            }
            false
        }
        "thread" => {
            if let Some(form) = crate::thread_profiles::profile(ctx.feats, &f) {
                // Opposite hands can have equal mass properties.
                let face = [0,1,2].map(|k| form.origin[k]+form.inward[k]*0.1);
                let start = [0,1,2].map(|k| form.origin[k]+form.inward[k]*0.001);
                let diameter = f.thread.get("diameter").and_then(Value::as_f64).unwrap_or(0.0);
                let d0 = ctx.design(choices, picks, None);
                let bore = ctx.body_faces(&d0).iter().any(|face| {
                    face.get("cylinder").filter(|c| !c.is_null()).is_some_and(|c| {
                        form.cuts_bore(diameter, c["radius"].as_f64().unwrap_or(0.0), v3(&c["axis"]), v3(&face["centroid"]))
                    })
                });
                // a bore already there takes the source's form as it is; otherwise the blind
                // bore before the thread is extended to carry it
                for (hand, as_drawn) in [("right", true), ("left", true), ("right", false), ("left", false)] {
                    if as_drawn && !bore {
                        continue;
                    }
                    let pick = if as_drawn { json!([face, start, hand, "bore"]) } else { json!([face, start, hand]) };
                    let p2 = picks.with(&format!("thread:{}", f.name), pick);
                    if try_pick(ctx, sh, i, choices, p2, &mut Vec::new(), true, sink) {
                        return true;
                    }
                }
            }
            // on a cylinder of the body so far about its size, from either end
            let d0 = ctx.design(choices, picks, None);
            let faces = ctx.body_faces(&d0);
            let r_major = f.thread.get("diameter").and_then(Value::as_f64).unwrap_or(0.0) / 2.0;
            let mut seen = Vec::new();
            for face in &faces {
                let Some(cyl) = face.get("cylinder").filter(|c| !c.is_null()) else { continue };
                let rad = cyl["radius"].as_f64().unwrap_or(0.0);
                if !(0.7 * r_major <= rad && rad <= 1.05 * r_major) {
                    continue;
                }
                let (ax, c, pt) = (v3(&cyl["axis"]), v3(&face["centroid"]), v3(&face["point"]));
                let h = face["area"].as_f64().unwrap_or(0.0) / (2.0 * std::f64::consts::PI * rad);
                let along: f64 = (0..3).map(|k| (pt[k] - c[k]) * ax[k]).sum();
                let rim = [0, 1, 2].map(|k| pt[k] - along * ax[k]);
                for sgn in [1.0, -1.0] {
                    let start = [0, 1, 2].map(|k| rim[k] + sgn * (h / 2.0 - 1e-3) * ax[k]);
                    let p2 = picks.with(&format!("thread:{}", f.name), json!([pt, start]));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "mirror" => {
            let whats = mirror_targets(&f, &sh.order[..i]);
            let planes = mirror_planes(ctx, &f, choices, picks);
            let mut seen = Vec::new();
            // a mirror that leaves the solid as it was has missed (the wrong features, or the
            // plane they are symmetric about): the others first
            let mut unchanged: Option<(Picks, Option<Eval>)> = None;
            for what in &whats {
                for plane in &planes {
                    let p2 = picks.with(&format!("mirror:{}", f.name), json!([plane, what]));
                    let (p2, r) = copies_that_add(ctx, choices, p2, &f.name);
                    if let (Some(vol), Some(e)) = (vol, r.as_ref().filter(|e| e.errors.is_empty())) {
                        if (e.volume.unwrap_or(0.0) - vol).abs() <= SAME * vol.max(1.0) {
                            if unchanged.is_none() {
                                unchanged = Some((p2, r));
                            }
                            continue;
                        }
                    }
                    if go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            if seen.is_empty() {
                if let Some((p2, r)) = unchanged {
                    return go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink);
                }
            }
            false
        }
        "split" => {
            // each tool it may be (the planes its record names, else each straight line of its
            // sketch), keeping both pieces, the first or the second
            let mut tools: Vec<Value> = Vec::new();
            // (a record's origin may be given in the model's axes or in the plane's own)
            for ([x, y, n], t) in &f.mirror_planes {
                let turned = [0, 1, 2].map(|i| t[0] * x[i] + t[1] * y[i] + t[2] * n[i]);
                for o in [*t, turned] {
                    let o = o.map(|c| round(c * 1000.0, 9) + 0.0);
                    let pl = json!({"origin": o, "x_dir": x.map(|c| round(c, 12)), "y_dir": y.map(|c| round(c, 12))});
                    let tl = json!({"plane": pl});
                    if !tools.contains(&tl) {
                        tools.push(tl);
                    }
                }
            }
            if f.mirror_face.is_some() {
                tools.extend(split_face_tools(ctx, &f, choices, picks));
            }
            if let Some(sk) = f.profile.as_deref().and_then(|p| ctx.by_fname(p)).and_then(|x| x.sketch.clone()) {
                if f.split_chain {
                    let chain = crate::features::split_curve_chain(&sk);
                    if chain.len() > 1 {
                        tools.push(json!({"line": chain[0], "curves": &chain[1..]}));
                    }
                } else {
                    let curves = crate::features::split_curve_ids(&sk);
                    tools.extend(curves.iter().map(|curve| json!({"line": curve})));
                    // two separate lines: split by one, keep a piece, split that by the other
                    if curves.len() == 2 && curves.iter().all(|c| c.starts_with('l')) {
                        for (a, b) in [(0, 1), (1, 0)] {
                            tools.extend([0, 1].map(|k| json!({"line": curves[a], "first_keep": k, "then": curves[b]})));
                        }
                    }
                }
            }
            // the first body, or where bosses were kept apart, each of theirs
            let mut bodies: Vec<Option<String>> = vec![None];
            if let Some(prev) = i.checked_sub(1).map(|k| sh.order[k].name.clone()) {
                let d = ctx.design(choices, picks, Some(&prev));
                let named = d["features"].as_array().into_iter().flatten().filter_map(|g| g["body_names"][0].as_str());
                bodies.extend(named.skip(1).map(|n| Some(n.to_string())));
            }
            let mut seen = Vec::new();
            for body in &bodies {
                for tool in &tools {
                    for keep in [Value::Null, json!(0), json!(1)] {
                        let pick = match body { Some(b) => json!([tool, keep, b]), None => json!([tool, keep]) };
                        let p2 = picks.with(&format!("split:{}", f.name), pick);
                        if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        "surfcut" => {
            // the splits are deterministic (one per sheet); the pieces all stay for the delete
            let (_d, r) = ctx.prefix(choices, picks, &f.name.clone());
            if !ok_at(ctx, sh, &r, i) {
                return false;
            }
            let r = r.unwrap();
            if !sh.reachable(ctx.rf.as_ref(), &r, i) {
                return false;
            }
            step(ctx, sh, i + 1, choices, picks, r.volume, sink)
        }
        "hole" => {
            // blind or through all, drilled one way or the other, at which of its sketch's points
            let mut seen: Vec<GeoKey> = Vec::new();
            if !f.points3d.is_empty() {
                // 3D-placed: each point's axis is the solid's own (no point sets to choose)
                for (a, c) in [(false, false), (false, true), (true, false), (true, true)] {
                    if a && !f.hole.contains_key("depth") && !seen.is_empty() {
                        return false;
                    }
                    let p2 = picks.with(&format!("hole:{}", f.name), json!([a, c]));
                    let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                    if !ok_at(ctx, sh, &r, i) {
                        continue;
                    }
                    let r = r.unwrap();
                    if let Some(vol) = vol {
                        if r.volume.unwrap_or(0.0) >= vol - SAME * vol.max(1.0) {
                            continue;
                        }
                    }
                    let key = geometry_key(&r);
                    if seen.contains(&key) {
                        continue;
                    }
                    seen.push(key);
                    if step(ctx, sh, i + 1, choices, &p2, r.volume, sink) {
                        return true;
                    }
                }
                return false;
            }
            let sk = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|x| x.sketch.clone()).unwrap();
            let mut ids: Vec<u32> = sk.points.keys().copied().collect();
            ids.sort();
            // (points in one place are one point, with the flags of all of them: a placement point
            // and the end of a line placing it lie on each other; one with a flag that no line
            // ends on stands for them, else one with a flag)
            let mut uniq: Vec<((i64, i64), Vec<(u32, Option<u8>)>)> = Vec::new();
            for pid in ids {
                let (u, v) = sk.points[&pid];
                let key = ((round(u, 9) * 1e9).round() as i64, (round(v, 9) * 1e9).round() as i64);
                let fl = sk.point_flags.get(&pid).copied();
                match uniq.iter_mut().find(|x| x.0 == key) {
                    Some(x) => x.1.push((pid, fl)),
                    None => uniq.push((key, vec![(pid, fl)])),
                }
            }
            let keep: BTreeSet<u32> = uniq.iter().map(|x| x.1[0].0).collect();
            let ends: BTreeSet<u32> = sk.lines.iter().flat_map(|l| [l.0, l.1]).collect();
            let flagged = |p: &&(u32, Option<u8>)| p.1.is_some_and(|f| f != 0);
            let stands = |ps: &[(u32, Option<u8>)]| ps.iter().filter(flagged).find(|p| !ends.contains(&p.0)).or_else(|| ps.iter().find(flagged)).map_or(ps[0].0, |p| p.0);
            let with = |want: &[u8]| uniq.iter().filter(|x| x.1.iter().any(|(_, f)| f.is_some_and(|f| want.contains(&f)))).map(|x| stands(&x.1)).collect::<BTreeSet<_>>();
            // Start with the recorded placements, including points whose flags exceed 2.
            // A single flagged point can otherwise lead the search through a complete tree
            // of partial hole sets before it tries the full placement set.
            let mut cands = hole_point_sets(&sk);
            for candidate in [with(&[2]), with(&[1, 2]), with(&[1]), keep.clone()] {
                if !cands.contains(&candidate) { cands.push(candidate); }
            }
            let mut sets: Vec<BTreeSet<u32>> = Vec::new();
            for (k, s) in cands.iter().enumerate() {
                if !s.is_empty() && !cands[..k].contains(s) {
                    sets.push(s.clone());
                }
            }
            // a hole on a 3D sketch's point is drilled into the face the point lies on, whatever
            // plane the sketch is given (SolidCraft's single hole): each point alone first, with an
            // axis for the direction (one that leaves the face is turned into it; one along the
            // face is refused)
            let mut combos: Vec<(bool, bool, BTreeSet<u32>, Option<[i64; 3]>)> = Vec::new();
            if sk.planes.first().is_some_and(|p| p.1.starts_with("a 3D sketch")) {
                for p in &keep {
                    for ax in [[1, 0, 0], [0, 1, 0], [0, 0, 1]] {
                        combos.push((false, false, BTreeSet::from([*p]), Some(ax)));
                    }
                }
            }

            for s in &sets {
                for (a, c) in [(false, false), (false, true), (true, false), (true, true)] {
                    combos.push((a, c, s.clone(), None));
                }
            }
            // where the part's own solid has holes of its size square to the sketch's plane that
            // its points miss, by a move along the plane (the origin the file gives a sketch on
            // a face can be off along the face): moved onto them first
            let prof = f.profile.clone().unwrap_or_default();
            let k = ctx.planes.get(&prof).copied().unwrap_or(0);
            let r = f.hole.get("diameter").and_then(Value::as_f64).map(|d| d / 2.0);
            let mut moves: Vec<Option<[f64; 2]>> = match r {
                Some(r) if !ctx.late() => hole_shifts(ctx, &prof, k, r).into_iter().map(Some).collect(),
                _ => vec![],
            };
            moves.push(None);
            'moves: for mv in moves {
                let base = match mv {
                    Some(d) => picks.with(&format!("shift:{prof}"), json!(d)),
                    None => picks.clone(),
                };
                let mut seen: Vec<GeoKey> = Vec::new();
                for (a, c, s, ax) in combos.iter().cloned() {
                    {
                        if ax.is_none() && a && !f.hole.contains_key("depth") && !seen.is_empty() {
                            continue 'moves; // (the Python's break leaves the hole's loop)
                        }
                        let mut p2 = base.with(&format!("hole:{}", f.name), json!([a, c])).with(&format!("holepts:{}", f.name), json!(s));
                        if let Some(ax) = ax {
                            p2 = p2.with(&format!("holedir:{}", f.name), json!(ax));
                        }
                        let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                        if !ok_at(ctx, sh, &r, i) {
                            continue;
                        }
                        let r = r.unwrap();
                        if let Some(vol) = vol {
                            if r.volume.unwrap_or(0.0) >= vol - SAME * vol.max(1.0) {
                                continue;
                            }
                        }
                        let key = geometry_key(&r);
                        if seen.contains(&key) {
                            continue;
                        }
                        seen.push(key);
                        if step(ctx, sh, i + 1, choices, &p2, r.volume, sink) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        "sheetclose" => {
            // a closed corner: the bends meeting at the corners, all of them or each alone, butt
            // or one flange over the other, either one covering
            let mut d = ctx.raw_design(choices, picks, None);
            let pending = d.as_object_mut().and_then(|o| o.remove("pending"));
            if pending.as_ref().and_then(Value::as_str) != Some(f.name.as_str()) {
                return false;
            }
            let pairs = sheet_close_pairs(ctx, &d);
            let mut sets: Vec<Vec<(String, String)>> = Vec::new();
            // all corners, each bend edge once (nearest pairs first)
            let mut used: Vec<&String> = Vec::new();
            let all: Vec<(String, String)> = pairs
                .iter()
                .filter(|(a, b)| {
                    let free = !used.contains(&a) && !used.contains(&b);
                    if free {
                        used.push(a);
                        used.push(b);
                    }
                    free
                })
                .cloned()
                .collect();
            if !all.is_empty() {
                sets.push(all);
            }
            for p in pairs.iter().take(8) {
                if !sets.contains(&vec![p.clone()]) {
                    sets.push(vec![p.clone()]);
                }
            }
            let mut seen = Vec::new();
            for s in &sets {
                for kind in ["butt", "full_overlap"] {
                    for swap in [false, true] {
                        let v: Vec<Value> = s.iter().map(|(a, b)| if swap { json!([b, a]) } else { json!([a, b]) }).collect();
                        let p2 = picks.with(&f.name, json!(v)).with(&format!("closekind:{}", f.name), json!(kind));
                        if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        _ => {
            // a fillet or chamfer: each edge set that fits, both sides for a one-sided chamfer
            let mut d = ctx.raw_design(choices, picks, None);
            let pending = d.as_object_mut().and_then(|o| o.remove("pending"));
            if pending.as_ref().and_then(Value::as_str) != Some(f.name.as_str()) {
                return false;
            }
            // A round taller than its circular boss can meet the boss's base. Try the
            // source-linked radial section once before enumerating ordinary fillet edges.
            if f.kind == "fillet" && !f.full_round && i > 0 && i + 1 == sh.order.len()
                && sh.order[i-1].kind == "boss"
                && sh.order[i-1].depth_mm.zip(f.radius_mm).is_some_and(|(h,r)| 0.0 < h && h < r) {
                let p2 = picks.with(&format!("round_boss:{}", f.name), json!(true));
                let candidate = ctx.raw_design(choices, &p2, None);
                if candidate.get("pending").is_none() && try_pick(ctx, sh, i, choices, p2, &mut Vec::new(), true, sink) {
                    return true;
                }
            }
            let known = picks.known.clone();
            let mut cands = if f.kind == "sheetedge" {
                sheet_edge_candidates(ctx, &d, &f)
            } else if f.kind == "sheetcorner" {
                sheet_corner_candidates(ctx, &d)
            } else {
                load_ref_edges(ctx);
                fillets::candidates(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()), ctx.ref_edges.as_deref().unwrap_or(&[]))
            };
            if cands.is_empty() && (f.kind == "fillet" || f.kind == "chamfer") {
                // none: one of the edges SolidWorks names may be gone before the fillet (a corner
                // a cut took off whole); a chamfer's the same (a sheet's corners broken flat)
                cands = fillets::candidates_less_one(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()));
                // every edge it names is one a round before it names too: that one took them, and
                // this one does nothing (kept, suppressed)
                let pair = |e: &crate::features::Edge| if (e.0.fid, e.0.v) <= (e.1.fid, e.1.v) { (e.0, e.1) } else { (e.1, e.0) };
                let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
                let taken = !f.edges.is_empty()
                    && f.edges.iter().all(|e| ctx.feats[..at].iter().any(|g| (g.kind == "fillet" || g.kind == "chamfer") && g.edges.iter().any(|h| pair(h) == pair(e))));
                if cands.is_empty() && taken {
                    cands.push((vec![], vec![]));
                }
                if ctx.feats.iter().any(|x| x.kind == "sheetrule") {
                    // a fillet in sheet metal whose edges match none of the design's: mostly the
                    // sheet's corners, tried as a break corner's are (after at most half the
                    // choices left to the sets above)
                    let corners = sheet_corner_candidates(ctx, &d);
                    if !corners.is_empty() {
                        cands.truncate(MAX_FILLET_CHOICES / 2);
                    }
                    for c in corners {
                        if !cands.iter().any(|x| x.0 == c.0) {
                            cands.push(c);
                        }
                    }
                }
            }
            if cands.len() > 1 && (f.kind == "fillet" || f.kind == "chamfer") {
                load_ref_edges(ctx);
                fillets::rounded_first(&mut cands, ctx.ref_edges.as_deref().unwrap_or(&[]));
            }
            if f.kind == "chamfer" && ctx.feats.iter().any(|x| x.kind == "chamfer" && !(x.own_faces.is_empty() && x.own_cones.is_empty())) {
                by_own_faces(ctx, &d, &f, &mut cands);
            }
            // an edge flange: where its bend starts on the edge, and which way it bends
            let mut opts: Vec<Option<Value>> = vec![None];
            if f.kind == "sheetedge" {
                opts = ["inside", "material_outside", "outside"].iter().flat_map(|p| [false, true].map(|fl| Some(json!([p, fl])))).collect();
            }
            let rf0 = ctx.rf.clone();
            let mut solid_later: Vec<Picks> = Vec::new();
            if ctx.left_out.iter().any(|x| x.0 == f.name) {
                // SolidCraft can't build it: kept suppressed, on the edges that fit best
                cands.retain(|c| !c.0.is_empty());
                let sets = cands.iter().take(fillets::choice_limit(&f)).map(|c| {
                    let mut once: IndexMap<String, Value> = IndexMap::new();
                    c.0.iter().for_each(|(mid, name)| { once.insert(name.clone(), mid.clone()); });
                    json!({"edges": once.values().collect::<Vec<_>>(), "edge_names": once.keys().map(|n| fillets::unmarked_name(n)).collect::<Vec<_>>()})
                }).collect();
                ctx.left_out_sets.insert(f.name.clone(), sets);
                for (edges, amaps) in cands.into_iter().take(1) {
                    let mut p2 = picks.with(&f.name, edges_value(&edges)).with(&format!("leave:{}", f.name), json!(true));
                    p2.known = Some(Rc::new(amaps));
                    if step(ctx, sh, i + 1, choices, &p2, vol, sink) {
                        return true;
                    }
                }
                return false;
            }
            for (edges, amaps) in cands.into_iter().take(fillets::choice_limit(&f)) {
                if ctx.late() {
                    return false;
                }
                let amaps = Rc::new(amaps);
                let half = if f.full_round { fillets::full_round_radius(&d, &edges, ctx.ev) } else { None };
                if f.full_round && half.is_none() {
                    continue;
                }
                // an edge flange whose edges end at rounds (where its profile is as wide as the
                // edge, or that isn't known): without a setback SolidCraft runs it on past the
                // round to the sharp corner, with one it stops that far short of the edge's end,
                // so a setback of next to nothing (1e-6 mm) ends it where the edge does. Which end
                // of the edge SolidCraft walks from first isn't known: all its edges one way
                // round, then the other (and each way mixed, for up to 3 edges). SolidWorks cuts
                // no relief there: a tear (none) first, then the rule's relief
                let mut opts = opts.clone();
                if f.kind == "sheetedge" && (1..=3).contains(&edges.len()) {
                    let want: Vec<f64> = f.hole.get("edge_lengths").and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(Value::as_f64).collect());
                    let lens: HashMap<String, f64> = ctx.ev.edges(&d).and_then(|a| a.as_array().cloned()).unwrap_or_default().iter()
                        .filter_map(|e| Some((e["name"].as_str()?.to_string(), e["length"].as_f64()?)))
                        .collect();
                    let ends: HashMap<String, ([f64; 3], [f64; 3])> = ctx.ev.edges(&d).and_then(|a| a.as_array().cloned()).unwrap_or_default().iter()
                        .filter_map(|e| Some((e["name"].as_str()?.to_string(), (v3(&e["start"]), v3(&e["end"])))))
                        .collect();
                    let mut backs: Vec<(f64, f64)> = Vec::new();
                    for (k, e) in edges.iter().enumerate() {
                        // its profile on the edge: set back as far as the profile's ends are from
                        // the edge's
                        if let Some((s, t)) = f.hole.get("profile_bases").and_then(|b| ends.get(&e.1).and_then(|(s, t)| base_setbacks(b, *s, *t))) {
                            let r6 = |x: f64| (x * 1e6).round() / 1e6;
                            backs.push((r6(s), r6(t)));
                            continue;
                        }
                        let fits = match (want.get(k), lens.get(&e.1)) {
                            (Some(w), Some(l)) => (l - w).abs() <= 0.5f64.max(w * 1e-3),
                            _ => true,
                        };
                        let round = |s: f64| if s > 0.0 { 1e-6 } else { 0.0 };
                        // a profile narrower than the edge: the flange set back as far from each
                        // of its ends (SolidWorks draws it on the edge, centred)
                        let width = f.hole.get("profile_widths").and_then(|a| a.get(k)).and_then(Value::as_f64);
                        if let (Some(w), Some(l)) = (width, lens.get(&e.1)) {
                            if l - w > 0.01 {
                                let s = ((l - w) / 2.0 * 1e6).round() / 1e6;
                                backs.push((s, s));
                                continue;
                            }
                        }
                        backs.push(if fits { edge_setbacks(ctx, &d, &e.1).map_or((0.0, 0.0), |(s, e)| (round(s), round(e))) } else { (0.0, 0.0) });
                    }
                    if backs.iter().any(|b| b.0 > 0.0 || b.1 > 0.0) {
                        // (all one way round first, then all the other, then the mixed ones)
                        let all = (1u32 << backs.len()) - 1;
                        let mut ways: Vec<Value> = Vec::new();
                        for mask in [0, all].into_iter().chain(1..all) {
                            let w: Vec<Value> = backs.iter().enumerate().map(|(k, b)| if mask >> k & 1 == 1 { json!([b.1, b.0]) } else { json!([b.0, b.1]) }).collect();
                            let w = json!(w);
                            if !ways.contains(&w) {
                                ways.push(w);
                            }
                        }
                        opts = opts
                            .iter()
                            .flat_map(|o| {
                                let o = o.clone().unwrap_or(json!([]));
                                ways.iter().flat_map(move |w| ["tear", ""].map(|r| Some(json!([o[0], o[1], w, r]))))
                            })
                            .collect();
                    }
                }
                let mut tries: Vec<Picks> = ways_for(&f, 1e-6)
                    .into_iter()
                    .flat_map(|way| opts.iter().map(move |o| (way, o.clone())))
                    .map(|((flip, angled), opt)| {
                        let mut p2 = picks.with(&f.name, edges_value(&edges)).with(&format!("flip:{}", f.name), json!(flip));
                        if angled {
                            p2 = p2.with(&format!("angled:{}", f.name), json!(true));
                        }
                        if let Some(half) = half {
                            p2 = p2.with(&format!("round:{}", f.name), json!(half));
                        }
                        if let Some(o) = opt {
                            p2 = p2.with(&format!("edgeopt:{}", f.name), o);
                        }
                        p2.known = Some(amaps.clone());
                        p2
                    })
                    .collect();
                // a chamfer of two unlike sides whose edges need them the other way round from one
                // another: that first, where the part's surfaces show it
                if let Some((first, mixed)) = tries.first().cloned().zip(mixed_flips(ctx, choices, picks, &f, &edges, &amaps)) {
                    tries.insert(0, first.with(&format!("flip:{}", f.name), mixed));
                }
                if f.kind == "sheetedge" && f.hole.contains_key("offset_mm") {
                    // an offset KeyWords shows (D6): each choice with it first, then without (the
                    // dimension may stay listed with the option off)
                    tries = tries.iter().map(|p| p.with(&format!("edgeoff:{}", f.name), json!(true))).chain(tries.iter().cloned()).collect();
                }
                if f.kind == "sheetedge" && f.depth_mm.is_none() {
                    // a flange made up to a vertex or a face, no height shown: built 10 and 20 high,
                    // each side of its box that moves with the height gives the height that puts
                    // that side where the part's is
                    let mut measured = Vec::new();
                    for p2 in &tries {
                        let at = |h: f64, ctx: &mut Ctx| {
                            let p = p2.with(&format!("edgeh:{}", f.name), json!(h));
                            let r = ctx.prefix(choices, &p, &f.name).1;
                            r.filter(|e| e.errors.is_empty()).and_then(|e| Some((e.lo?, e.hi?)))
                        };
                        // (higher where 10 is below the least height the bend takes)
                        let Some((h1, (lo1, hi1), (lo2, hi2))) = [10.0, 30.0].into_iter().find_map(|h| Some((h, at(h, ctx)?, at(h + 10.0, ctx)?))) else { continue };
                        let (Some(rlo), Some(rhi)) = (rf0.as_ref().and_then(|e| e.lo), rf0.as_ref().and_then(|e| e.hi)) else { continue };
                        let mut hs: Vec<f64> = Vec::new();
                        for k in 0..3 {
                            for (a, b, want) in [(lo1[k], lo2[k], rlo[k]), (hi1[k], hi2[k], rhi[k])] {
                                let rate = (b - a) / 10.0;
                                if rate.abs() > 0.05 {
                                    let h = h1 + (want - a) / rate;
                                    if h > 0.0 && !hs.iter().any(|x| (x - h).abs() < 1e-6) {
                                        hs.push(h);
                                    }
                                }
                            }
                        }
                        for h in hs {
                            measured.push(p2.with(&format!("edgeh:{}", f.name), json!((h * 1e6).round() / 1e6)));
                        }
                    }
                    tries = measured;
                }
                if f.kind == "sheetedge" {
                    // a flange's bend inside or outside the sheet, up or down: first the ones whose
                    // box shares more of its sides with the part's
                    let mut ranked: Vec<(usize, usize, Picks)> = tries
                        .into_iter()
                        .map(|p2| {
                            let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                            (box_sides_shared(rf0.as_ref(), r.as_ref()), 0, p2)
                        })
                        .collect();
                    // (where more than one shares the most, which can't tell a flange's sides apart,
                    // those whose flat faces lie in fewer planes the part has no face in first: the
                    // material inside or outside the edge leaves a wall in a plane of its own)
                    let best = ranked.iter().map(|x| x.0).max().unwrap_or(0);
                    let tied = ranked.iter().filter(|x| x.0 == best).count();
                    if best > 0 && (2..=8).contains(&tied) {
                        for x in ranked.iter_mut().filter(|x| x.0 == best) {
                            let (d, r) = ctx.prefix(choices, &x.2, &f.name);
                            x.1 = if r.is_some_and(|e| e.errors.is_empty()) { planes_missed(ctx, &d) } else { usize::MAX };
                        }
                    }
                    ranked.sort_by_key(|(s, m, _)| (std::cmp::Reverse(*s), *m)); // stable
                    tries = ranked.into_iter().map(|(_s, _m, p2)| p2).collect();
                }
                // a fillet with several sizes: each way of giving its edges one, after the one size
                let count = edges.iter().map(|e| &e.1).collect::<HashSet<_>>().len();
                let sizes = f.variable_radii_mm.len() + 1;
                // (only while the ways stay few enough to build: a file may name any number of sizes)
                if f.kind == "fillet" && sizes > 1 && (2..=4).contains(&count) && sizes.checked_pow(count as u32).is_some_and(|n| n <= 1024) {
                    let mixed: Vec<Picks> = tries.iter().flat_map(|p| (1..sizes.pow(count as u32)).map(|mut n| {
                        let which: Vec<usize> = (0..count).map(|_| { let k = n % sizes; n /= sizes; k }).collect();
                        p.with(&format!("radii:{}", f.name), json!(which))
                    })).collect();
                    tries.extend(mixed);
                }
                // and first of all, each edge the size of the round the part has beside it
                if f.kind == "fillet" && sizes > 1 {
                    if let Some(which) = sizes_beside(ctx, &f, &edges) {
                        let read: Vec<Picks> = tries.iter().map(|p| p.with(&format!("radii:{}", f.name), json!(which))).collect();
                        tries.splice(0..0, read);
                    }
                }
                // each way again, after itself, with its rounds that run into each other on their own
                if f.kind == "fillet" && !f.full_round && edges.len() > 2 {
                    tries = tries.into_iter().flat_map(|p| {
                        let meet = meeting_pairs(ctx, choices, &p, &f, &edges).map(|pairs| p.with(&format!("meet:{}", f.name), json!(pairs)));
                        std::iter::once(p).chain(meet)
                    }).collect();
                }
                // only the ways that leave the most of a chamfer's own faces where the part has
                // them: two ways can share their volume and area (a corner's two setbacks
                // swapped), and the search seldom comes back this far for the shape check
                if f.kind == "chamfer" && !f.own_faces.is_empty() && tries.len() > 1 && !ctx.by_surfaces {
                    let missed: Vec<Option<usize>> = tries.iter().map(|p| {
                        let (d, r) = ctx.prefix(choices, p, &f.name);
                        r.filter(|r| r.errors.is_empty()).map(|_| {
                            let built = fillets::body_faces(&d, ctx.ev);
                            f.own_faces.iter().filter(|face| !built.iter().any(|b| on_plane(b, face))).count()
                        })
                    }).collect();
                    if let Some(least) = missed.iter().flatten().min().copied() {
                        // (one that doesn't build as it is may still, without the tangent chain)
                        tries = tries.into_iter().zip(missed).filter(|(_, m)| m.is_none_or(|m| m == least)).map(|(p, _)| p).collect();
                    }
                }
                for p2 in tries {
                    if ctx.late() {
                        return false;
                    }
                    // (the whole set on a solid copy of the sheet, once all on the sheet failed)
                    if f.kind == "fillet" {
                        let r_all = ctx.prefix(choices, &p2, &f.name).1;
                        if let Some(p3) = on_solid(ctx, &f, &p2, &r_all) {
                            solid_later.push(p3);
                        }
                    }
                    let (p2, _d, r) = rounds_kept(ctx, choices, p2, &f, &edges);
                    if !ok_at(ctx, sh, &r, i) || !sh.reachable(rf.as_ref(), r.as_ref().unwrap(), i) {
                        continue;
                    }
                    if step(ctx, sh, i + 1, choices, &p2, r.unwrap().volume, sink) {
                        return true;
                    }
                }
            }
            for p3 in solid_later {
                if ctx.late() {
                    return false;
                }
                let (_d, r) = ctx.prefix(choices, &p3, &f.name);
                if !ok_at(ctx, sh, &r, i) || !sh.reachable(rf.as_ref(), r.as_ref().unwrap(), i) {
                    continue;
                }
                if step(ctx, sh, i + 1, choices, &p3, r.unwrap().volume, sink) {
                    return true;
                }
            }
            if f.kind == "fillet" && !picks.v.keys().any(|k| k.starts_with("round_cut:")) {
                let cuts: Vec<String> = sh.order[..i].iter().filter(|x| x.kind == "cut")
                    .filter(|op| op.profile.as_deref().and_then(|p| ctx.by_fname(p)).and_then(|g| g.sketch.as_ref())
                        .and_then(|sk| crate::round_profiles::cut_plan(op, sk, &f)).is_some())
                    .map(|op| op.name.clone()).collect();
                for cut in cuts {
                    let p2 = picks.with(&format!("round_cut:{}", f.name), json!(cut));
                    let (_, r) = ctx.prefix(choices, &p2, &f.name);
                    if ok_at(ctx, sh, &r, i) {
                        if let Some(r) = r {
                            if sh.reachable(ctx.rf.as_ref(), &r, i) &&
                                step(ctx, sh, i + 1, choices, &p2, r.volume, sink) { return true; }
                        }
                    }
                }
            }
            false
        }
    }
}

#[cfg(test)]
mod rebuild_tests {
    use super::*;

    #[test]
    fn a_step_goes_by_all_but_how_the_cuts_before_it_were_made() {
        struct Nothing;
        impl Evaluator for Nothing {
            fn evaluate(&mut self, _: &Value) -> Option<Eval> { None }
            fn edges(&mut self, _: &Value) -> Option<Value> { None }
            fn faces(&mut self, _: &Value) -> Option<Value> { None }
            fn difference_volume(&mut self, _: &Value, _: &Value) -> Option<f64> { None }
            fn now(&self) -> f64 { 0.0 }
        }
        let feature = |kind: &str, name: &str, profile: &str| { let mut f = Feature::new(kind, name, 0, ""); f.profile = Some(profile.into()); f };
        let key = |i: usize, last: &str, plane: (&str, usize), choice: Option<(&str, &str)>, pick: Option<(&str, i64)>, vol: f64| -> Option<String> {
            let order = vec![feature("boss", "Boss", "Sketch1"), feature("cut", "Cut", "Sketch2"), feature(last, "Last", "Sketch3")];
            let mut feats = order.clone();
            let no = || vec![false; 3];
            let sh = Shared { holes_after: vec![None, None, None], flat: no(), order, adds: vec![], likely: vec![], first_scale: 3, cut_after: no(), add_after: no(),
                fold_after: no(), takes_only: no(), move_after: no() };
            let mut ev = Nothing;
            let mut ctx = Ctx {
                name: "test".into(), feats: &mut feats, planes: HashMap::new(),
                constraints: false, dimensions_only: false, ev: &mut ev, placing: None, rf: None, deadline: Rc::new(std::cell::Cell::new(10.0)),
                last_deadline: 10.0, out: Outcome::default(), relax_box: false, box_blocked: false,
                unsupported: HashMap::new(), reach: None, deepest: 0, fails: HashMap::new(),
                reference: json!({}), ref_faces: None, by_surfaces: false, ref_planes: None, dead_ends: HashMap::new(), missed: HashMap::new(), ref_edges: None, ref_edge_lengths: Vec::new(),
                solid: false, solid_wanted: false, first_until: 0.0, deep_at: 0.0, patience: 0.0,
                unclosed: HashSet::new(), by_curves: HashSet::new(), closed: HashSet::new(), hopeless: None,
                left_out: vec![], left_out_sets: HashMap::new(), instead: None, turns: 2, turning: false, flips: MASS_FLIPS, refused: HashSet::new(), refused_until: 0.0, keep_partial: false, best: None,
            };
            ctx.planes = [("Sketch2".to_string(), 0), ("Sketch3".to_string(), 0)].into();
            ctx.planes.insert(plane.0.into(), plane.1);
            let mut choices: Choices = [("Boss", "positive"), ("Cut", "positive")].map(|(k, v)| (k.to_string(), json!([v, null]))).into();
            choices.extend(choice.map(|(k, v)| (k.to_string(), json!([v, null]))));
            let mut picks = Picks::new().with("to:Cut", json!([0, 0, 1]));
            if let Some((k, v)) = pick { picks = picks.with(k, json!(v)); }
            going_on_from(&ctx, &sh, i, &choices, &picks, Some(vol))
        };
        let on = ("Sketch3", 0);
        let same = key(2, "cut", on, None, None, 5.0);
        assert!(same.is_some());
        for alike in [key(2, "cut", on, Some(("Cut", "symmetric")), None, 5.0), key(2, "cut", on, None, Some(("to:Cut", 2)), 5.0),
                      key(2, "cut", on, None, Some(("start:Cut", 1)), 5.0), key(2, "cut", ("Sketch2", 1), None, None, 5.0)] {
            assert_eq!(alike, same);
        }
        for other in [key(2, "cut", on, Some(("Boss", "negative")), None, 5.0), key(2, "cut", on, None, Some(("to:Boss", 1)), 5.0),
                      key(2, "cut", on, None, Some(("drop:Cut", 1)), 5.0), key(2, "cut", on, None, Some(("profile_lines:Sketch3", 1)), 5.0),
                      key(2, "cut", ("Sketch3", 1), None, None, 5.0), key(2, "cut", on, None, None, 5.1), key(1, "cut", on, None, None, 5.0)] {
            assert_ne!(other, same);
        }
        assert!(key(0, "cut", on, None, None, 5.0).is_none());
        assert!(key(2, "mirror", on, None, None, 5.0).is_none()); // it repeats the cut as it was made
    }

    /// Each solid is gone on from once: only how a cut was made is left out.
    #[test]
    fn solids_are_told_apart_by_all_but_their_cuts_settings() {
        let design = json!({"features": [
            {"id": 1, "name": "Sketch1", "type": "sketch", "plane": "XY", "sketch": {"points": [{"pos": [0.0, 1.0]}], "curves": [{"id": "l1"}]}},
            {"id": 3, "name": "Sketch2", "type": "sketch", "plane": "XY", "sketch": {"points": [], "curves": []}},
            {"id": 2, "name": "Boss", "type": "extrude", "sketch": 1, "operation": "new", "extent": {"direction": "positive"}},
            {"id": 4, "name": "Cut", "type": "extrude", "sketch": 3, "operation": "cut", "extent": {"direction": "positive"}}]});
        let edges = json!([{"name": "F2:side:l1|F2:top", "mid": [1.0, 2.0, 3.0]}]);
        let same = solid_key(&design, &edges);
        let with = |at: &str, v: Value| { let mut d = design.clone(); *d.pointer_mut(at).unwrap() = v; solid_key(&d, &edges) };
        let edge = |at: &str, v: Value| { let mut e = edges.clone(); *e.pointer_mut(at).unwrap() = v; solid_key(&design, &e) };
        assert_eq!(with("/features/3/extent/direction", json!("symmetric")), same);
        assert_eq!(edge("/0/mid/0", json!(1.0 + 1e-9)), same);
        assert_eq!(with("/features/1/plane", json!("XZ")), same);
        assert_ne!(with("/features/0/plane", json!("XZ")), same);
        assert_ne!(with("/features/2/extent/direction", json!("negative")), same);
        assert_ne!(with("/features/0/sketch/points/0/pos/1", json!(1.5)), same);
        assert_ne!(with("/features/3/id", json!(5)), same);
        assert_ne!(edge("/0/mid/2", json!(3.1)), same);
        let mut deeper = design.clone();
        deeper["params"] = json!([{"name": "Boss_D1", "expr": "5"}]);
        assert_ne!(solid_key(&deeper, &edges), same);
        assert_ne!(edge("/0/name", json!("F2:side:l1|F2:start")), same);
    }

    #[test]
    fn named_planar_end_pairs_use_parallel_faces_and_preserve_offsets() {
        use crate::features::{FaceRef, FRONT};
        let mut source = Feature::new("boss", "Source", 0, "moExtrusion_c"); source.fid = 12;
        let mut profile = Feature::new("sketch", "Profile", 0, "moSketch_c");
        let mut sk = Sketch::new("Profile", 0);
        sk.add_plane(&(FRONT, [0.0; 3]), "test", false);
        profile.sketch = Some(sk);
        let mut f = Feature::new("cut", "Cut", 0, "moCut_c");
        f.profile = Some("Profile".into());
        f.end_type = Some(4);
        f.end_face = Some(FaceRef { side: true, fid: 12, v: 6 });
        let feats = vec![source, profile];
        let design = json!({"features":[{"id":2,"name":"Source","type":"extrude"}]});
        let faces = vec![
            json!({"name":"F2:side:l3","point":[0,0,-7],"plane_normal":[0,0,1]}),
            json!({"name":"F2:side:l6","point":[0,0,-12],"plane_normal":[0,0,-1]}),
            json!({"name":"F9:top","point":[0,0,-2],"plane_normal":[0,0,1]}),
            json!({"name":"F9:top","point":[0,0,-0.5],"plane_normal":[1,0,1]}),
        ];
        let pairs = named_end_pairs(&f, &feats, &design, &faces, &HashMap::new());
        assert_eq!(pairs[0], ("negative", 10.0, -2.0));
        f.end_type = Some(5); f.depth_mm = Some(2.0);
        let pairs = named_end_pairs(&f, &feats, &design, &faces, &HashMap::new());
        assert_eq!(pairs[0], ("negative", 12.0, -2.0));
        assert_eq!(pairs[1], ("negative", 8.0, -2.0));
        f.end_face = None;
        assert!(named_end_pairs(&f, &feats, &design, &faces, &HashMap::new()).is_empty());
    }

    #[test]
    fn projected_ends_filter_before_bound_and_offsets_can_cross_start() {
        use crate::features::{FaceRef, FRONT};
        let mut source = Feature::new("boss", "Source", 0, "moExtrusion_c"); source.fid = 12;
        let mut profile = Feature::new("sketch", "Profile", 0, "moSketch_c");
        let mut sk = Sketch::new("Profile", 0);
        sk.add_plane(&(FRONT, [0.0; 3]), "test", false);
        profile.sketch = Some(sk);
        let mut f = Feature::new("cut", "Cut", 0, "moCut_c");
        f.profile = Some("Profile".into()); f.end_type = Some(5); f.depth_mm = Some(5.0);
        f.end_face = Some(FaceRef { side: true, fid: 12, v: 6 });
        let feats = vec![source, profile];
        let design = json!({"features":[{"id":2,"name":"Source","type":"extrude"}]});
        let mut faces: Vec<Value> = (10..20).map(|i| json!({"name":format!("F2:side:l{i}"),"point":[0,0,i],"plane_normal":[1,0,0]})).collect();
        faces.extend([
            json!({"name":"F2:side:l6","point":[0,0,2],"plane_normal":[0,0,1]}),
            json!({"name":"F2:side:l3","point":[0,0,8],"plane_normal":[0,0,1]}),
            json!({"name":"F9:top","point":[0,0,1],"plane_normal":[0,0,1]}),
        ]);
        let spans = named_end_spans(&f, &feats, &design, &faces, &HashMap::new());
        assert_eq!(&spans[..2], &[("negative",3.0),("positive",7.0)]);
        let pairs = named_end_pairs(&f, &feats, &design, &faces, &HashMap::new());
        assert_eq!(&pairs[..4], &[("negative",4.0,1.0),("positive",6.0,1.0),("positive",2.0,1.0),("positive",12.0,1.0)]);
    }

    #[test]
    fn opposing_named_sides_order_distinct_prefixes() {
        use crate::features::{FaceRef, FRONT};
        let mut source = Feature::new("boss", "Source", 0, "test"); source.fid = 12;
        let mut profile = Feature::new("sketch", "Profile", 0, "test");
        let mut sk = Sketch::new("Profile", 0); sk.add_plane(&(FRONT, [0.0; 3]), "test", false); profile.sketch = Some(sk);
        let mut f = Feature::new("cut", "Cut", 0, "test");
        f.profile = Some("Profile".into()); f.end_type = Some(4); f.end_face = Some(FaceRef { side: true, fid: 12, v: 6 });
        let feats = [source, profile];
        let d = json!({"features":[{"id":2,"name":"Source","type":"extrude"},{"id":9,"name":"Other","type":"extrude"}]});
        let faces = vec![json!({"name":"F2:side:l6","point":[0,0,-12],"plane_normal":[0,0,-1]}),
                         json!({"name":"F9:side:l1","point":[0,0,-1],"plane_normal":[0,0,1]}),
                         json!({"name":"F2:side:l2","point":[0,0,-2],"plane_normal":[0,0,1]})];
        assert_eq!(anchored_end_pair(&f, &feats, &d, &faces, &HashMap::new()), Some((("negative",12.0),("negative",10.0,-2.0))));
        assert!(anchored_end_pair(&f, &feats, &d, &faces[..2], &HashMap::new()).is_none());
        let a = Eval { volume: Some(10.0), area: Some(8.0), lo: Some([0.0;3]), hi: Some([1.0;3]), com: Some([0.5;3]), ..Default::default() };
        assert!(!prefer_paired_prefix(Some(&a), Some(&a)));
        let mut b = a.clone(); b.volume = Some(9.0);
        assert!(prefer_paired_prefix(Some(&a), Some(&b)));
        assert!(!prefer_paired_prefix(Some(&a), None));
    }

    #[test]
    fn crossing_disk_requires_unique_curved_reference_support() {
        let mut sk = Sketch::new("Profile", 0);
        for (id, p) in [(1, (0.0, 0.0)), (2, (0.015, -0.008)), (3, (0.024, -0.008)),
                        (4, (0.024, 0.008)), (5, (0.015, 0.008))] {
            sk.points.insert(id, p);
        }
        sk.lines = vec![(2, 3), (3, 4), (4, 5), (5, 2)];
        sk.circles = vec![(1, 0.020)];
        let frame = ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);
        let arc = ([20.0, 0.0, 7.0], [0.0, 20.0, 7.0], [10.0 * 2.0_f64.sqrt(), 10.0 * 2.0_f64.sqrt(), 7.0]);
        assert_eq!(overlapping_circle_drops(&sk), vec![(0, vec!["l1".into(), "l2".into(), "l3".into(), "l4".into()])]);
        assert_eq!(supported_circle_drop(&sk, &frame, &[arc], &[]), Some(vec!["l1".into(), "l2".into(), "l3".into(), "l4".into()]));
        assert_eq!(supported_circle_drop(&sk, &frame, &[], &[]), None);
        assert_eq!(supported_circle_drop(&sk, &frame, &[([20.0, 0.0, 7.0], [0.0, 20.0, 7.0], [10.0, 10.0, 7.0])], &[]), None);
        sk.construction_circles.insert(0);
        assert!(overlapping_circle_drops(&sk).is_empty());
    }

    #[test]
    fn closed_circle_requires_length_and_antipodal_reference_points() {
        let mut sk = Sketch::new("Profile", 0);
        for (id, p) in [(1, (0.0, 0.0)), (2, (0.015, -0.008)), (3, (0.024, -0.008)),
                        (4, (0.024, 0.008)), (5, (0.015, 0.008))] { sk.points.insert(id, p); }
        sk.lines = vec![(2, 3), (3, 4), (4, 5), (5, 2)];
        sk.circles = vec![(1, 0.020)];
        let frame = ([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]], [0.; 3]);
        let rim = ([20., 0., 7.], [20., 0., 7.], [-20., 0., 7.]);
        let length = 40.0 * std::f64::consts::PI;
        assert!(supported_circle_drop(&sk, &frame, &[rim], &[Some(length)]).is_some());
        assert!(supported_circle_drop(&sk, &frame, &[rim], &[None]).is_none());
        assert!(supported_circle_drop(&sk, &frame, &[rim], &[Some(length + 0.1)]).is_none());
        let asymmetric = (rim.0, rim.1, [0., 20., 7.]);
        assert!(supported_circle_drop(&sk, &frame, &[asymmetric], &[Some(length)]).is_none());
        let tilted = (rim.0, rim.1, [-20., 0., 8.]);
        assert!(supported_circle_drop(&sk, &frame, &[tilted], &[Some(length)]).is_none());
        let straight = (rim.0, rim.1, rim.0);
        assert!(supported_circle_drop(&sk, &frame, &[straight], &[Some(length)]).is_none());
        sk.points.insert(6, (0.001, 0.0));
        sk.circles.push((6, 0.020));
        let other = ([21., 0., 7.], [21., 0., 7.], [-19., 0., 7.]);
        assert!(supported_circle_drop(&sk, &frame, &[rim, other], &[Some(length), Some(length)]).is_none());
    }

    #[test]
    fn closed_circle_from_solidcraft_edges() {
        use crate::cli::CliEvaluator;
        let Some(mut ev) = CliEvaluator::find() else { return; };
        let mut sk = Sketch::new("Profile", 0);
        for (id, p) in [(1, (0.0, 0.0)), (2, (0.015, -0.008)), (3, (0.024, -0.008)),
                        (4, (0.024, 0.008)), (5, (0.015, 0.008))] { sk.points.insert(id, p); }
        sk.lines = vec![(2, 3), (3, 4), (4, 5), (5, 2)];
        sk.circles = vec![(1, 0.020)];
        let frame = ([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]], [0.; 3]);
        let mut reference_sketch = sk.clone();
        reference_sketch.construction.extend(0..4);
        reference_sketch.add_plane(&frame, "test", false);
        let mut profile = Feature::new("sketch", "Profile", 0, "test");
        profile.sketch = Some(reference_sketch);
        let mut boss = Feature::new("boss", "Body", 1, "test");
        boss.profile = Some("Profile".into());
        boss.depth_mm = Some(10.);
        let reference = design::design("Reference", &mut [profile, boss], &Choices::new(),
            &HashMap::new(), false, &Picks::new(), None);
        let records = ev.edges(&reference).expect("SolidCraft edges");
        let (edges, lengths) = reference_edge_data(records.as_array().expect("edge array"));
        assert!(supported_circle_drop(&sk, &frame, &edges, &lengths).is_some());
    }

    #[test]
    fn a_design_with_only_more_sketches_has_the_same_solid() {
        let design = |features: &[(i64, &str)], params: &[(&str, &str)]| json!({"format": "solidcraft/55", "name": "Part", "next_id": features.len(),
            "features": features.iter().map(|(id, t)| json!({"id": id, "type": t})).collect::<Vec<_>>(),
            "params": params.iter().map(|(n, e)| json!({"name": n, "expr": e})).collect::<Vec<_>>()});
        let own = design(&[(1, "sketch"), (2, "extrude")], &[("D1", "5")]);
        assert!(only_sketches_more(&own, &design(&[(1, "sketch"), (2, "extrude"), (3, "sketch")], &[("D1", "5"), ("D2", "7")])));
        for other in [
            design(&[(1, "sketch"), (2, "extrude"), (3, "fillet")], &[("D1", "5")]),
            design(&[(1, "sketch"), (3, "extrude"), (4, "sketch")], &[("D1", "5")]),
            design(&[(1, "sketch")], &[("D1", "5")]),
            design(&[(1, "sketch"), (2, "extrude"), (3, "sketch")], &[("D1", "6")]),
        ] {
            assert!(!only_sketches_more(&own, &other));
        }
        let mut flat = design(&[(1, "sketch"), (2, "extrude"), (3, "sketch")], &[("D1", "5")]);
        flat["sheet"] = json!({"thickness": "1"});
        assert!(!only_sketches_more(&own, &flat));
        assert!(!only_sketches_more(&design(&[], &[]), &design(&[(1, "sketch")], &[])));

        // and is asked for its edges and faces as the design built already, once that built
        struct Host(Vec<usize>);
        impl Evaluator for Host {
            fn evaluate(&mut self, design: &Value) -> Option<Eval> {
                let bad = design["name"] == "Bad";
                Some(Eval { errors: if bad { vec!["no".into()] } else { vec![] }, ..Default::default() })
            }
            fn edges(&mut self, design: &Value) -> Option<Value> {
                self.0.push(design["features"].as_array().unwrap().len());
                Some(json!([]))
            }
            fn faces(&mut self, design: &Value) -> Option<Value> { self.edges(design) }
            fn difference_volume(&mut self, _: &Value, _: &Value) -> Option<f64> { None }
            fn now(&self) -> f64 { 0.0 }
        }
        let longer = design(&[(1, "sketch"), (2, "extrude"), (3, "sketch")], &[("D1", "5")]);
        let longest = design(&[(1, "sketch"), (2, "extrude"), (3, "sketch"), (4, "sketch")], &[("D1", "5")]);
        let mut host = Host(vec![]);
        let mut timed = Timed { inner: &mut host, deadline: Rc::new(std::cell::Cell::new(10.0)), seen: HashMap::new(), evals: HashMap::new(), built: vec![], unlike: HashSet::new(), hits: 0, misses: 0 };
        timed.edges(&longer);
        timed.evaluate(&own);
        timed.edges(&longest);
        timed.edges(&own);
        timed.faces(&longest);
        let (mut bad, mut bad_longer) = (own.clone(), longer.clone());
        bad["name"] = json!("Bad");
        bad_longer["name"] = json!("Bad");
        timed.evaluate(&bad);
        timed.faces(&bad_longer);
        drop(timed);
        assert_eq!(host.0, [3, 2, 2, 3]);
    }

    #[test]
    fn prefix_center_is_a_preference_only_with_valid_bounds() {
        let mut f = Feature::new("cut", "feature", 0, "test");
        f.bbox_center_mm = Some([0.0, 1.5, 0.0]);
        let mut r = Eval { lo: Some([-50.0, -10.0, -25.0]), hi: Some([50.0, 13.0, 25.0]), ..Default::default() };
        assert_eq!(prefix_center_matches(&f, &r), Some(true));
        r.hi = Some([50.0, 6.5, 25.0]);
        assert_eq!(prefix_center_matches(&f, &r), Some(false));
        r.hi = Some([50.0, -11.0, 25.0]);
        assert_eq!(prefix_center_matches(&f, &r), None);
        r.hi = Some([50.0, f64::NAN, 25.0]);
        assert_eq!(prefix_center_matches(&f, &r), None);
        f.kind = "sketch".into();
        assert_eq!(prefix_center_matches(&f, &r), None);
    }

    #[test]
    fn temporary_box_requires_recorded_center_first_plane_and_later_trim() {
        use crate::features::FRONT;
        let mut profile = Feature::new("sketch", "Profile", 0, "test");
        let mut sk = Sketch::new("Profile", 0);
        sk.add_plane(&(FRONT, [0.0; 3]), "test", false);
        profile.sketch = Some(sk);
        let mut first = Feature::new("boss", "First", 0, "test");
        first.profile = Some("Profile".into()); first.depth_mm = Some(12.0);
        first.bbox_center_mm = Some([0.0, 0.0, 6.0]);
        let mut prefix = Feature::new("cut", "Prefix", 0, "test");
        prefix.bbox_center_mm = Some([0.0, 0.0, 6.0]);
        let r = Eval { lo: Some([-4.0, -4.0, 0.0]), hi: Some([4.0, 4.0, 12.0]), ..Default::default() };
        let planes = HashMap::new();
        assert!(temporary_box_matches_record(&[profile.clone(), first.clone(), prefix.clone()], &planes, &prefix, &r, true));
        assert!(!temporary_box_matches_record(&[profile.clone(), first.clone(), prefix.clone()], &planes, &prefix, &r, false));
        prefix.bbox_center_mm = Some([0.0, 0.0, 5.0]);
        assert!(!temporary_box_matches_record(&[profile.clone(), first.clone(), prefix.clone()], &planes, &prefix, &r, true));
        prefix.bbox_center_mm = Some([0.0, 0.0, 6.0]); first.depth_mm = Some(8.0);
        assert!(!temporary_box_matches_record(&[profile, first, prefix.clone()], &planes, &prefix, &r, true));
    }

    #[test]
    fn end_face_planes_prefer_direct_records_with_corroborated_first_boss() {
        use crate::features::{FaceRef, FRONT};
        let direct = "face it is on (after its points)";
        let offset = "face it is on (after its points), its offset in the plane's axes";
        let mut profile = Feature::new("sketch", "First profile", 0, "test");
        let mut sk = Sketch::new("First profile", 0); sk.add_plane(&(FRONT, [0.0;3]), direct, false); profile.sketch = Some(sk);
        let mut first = Feature::new("boss", "First", 0, "test");
        first.profile = Some("First profile".into()); first.depth_mm = Some(12.0); first.bbox_center_mm = Some([0.0,0.0,6.0]);
        let mut end_profile = Feature::new("sketch", "End profile", 0, "test");
        let mut sk = Sketch::new("End profile", 0); sk.add_plane(&(FRONT, [0.0;3]), direct, false);
        sk.add_plane(&(FRONT, [1.0,0.0,0.0]), offset, false); end_profile.sketch = Some(sk);
        let mut cut = Feature::new("cut", "Cut", 0, "test");
        cut.profile = Some("End profile".into()); cut.end_type = Some(4); cut.end_face = Some(FaceRef { side:false, fid:12, v:0 });
        let mut feats = vec![profile, first, end_profile, cut];
        assert_eq!(end_face_plane_rank(&feats, "End profile", direct), 0);
        assert_eq!(end_face_plane_rank(&feats, "End profile", offset), 1);
        assert_eq!(end_face_plane_rank(&feats, "End profile", "face the sketch is on, its offset in the plane's axes"), 1);
        assert_eq!(end_face_plane_rank(&feats, "End profile", "plane reference, its offset in the plane's axes"), 0);
        feats[3].end_face = None;
        assert_eq!(end_face_plane_rank(&feats, "End profile", offset), 0);
        feats[3].end_face = Some(FaceRef { side:false, fid:12, v:0 }); feats[1].depth_mm = Some(8.0);
        assert_eq!(end_face_plane_rank(&feats, "End profile", offset), 0);
    }

    #[test]
    fn move_face_candidates_require_recorded_sources_and_planar_faces() {
        let mut boss = Feature::new("boss", "Boss", 0, "moExtrusion_c"); boss.fid = 8;
        let mut cut = Feature::new("cut", "Cut", 0, "moICE_c"); cut.fid = 9;
        let mut moved = Feature::new("moveface", "Move", 1, "moMoveFace_c");
        moved.move_selection = vec![(8, 11, false), (9, 10, false), (9, 14, false)];
        let prefix = json!({"features": [{"id": 2, "name": "Boss"}, {"id": 4, "name": "Cut"}]});
        let mut faces = vec![
            json!({"name":"F2:side:l1", "point":[2,1,0], "plane_normal":[1,0,0]}),
            json!({"name":"F4:side:l1", "point":[4,1,0], "plane_normal":[1,0,0]}),
            json!({"name":"F4:side:l2", "point":[4,2,0], "plane_normal":[1,0,0]}),
            json!({"name":"F4:top", "point":[0,0,1], "plane_normal":[0,0,1]}),
        ];
        let candidates = move_face_candidates(&moved, &[boss.clone(), cut.clone()], &prefix, &faces);
        assert_eq!(candidates, vec![json!([[[2,1,0],[4,1,0],[4,2,0]],1]),
                                    json!([[[2,1,0],[4,1,0],[4,2,0]],-1])]);
        faces[2]["plane_normal"] = Value::Null;
        assert!(move_face_candidates(&moved, &[boss, cut], &prefix, &faces).is_empty());
    }

    #[test]
    fn move_translation_leaves_tangent_planes_unchanged() {
        let mut boss = Feature::new("boss", "Boss", 0, "moExtrusion_c"); boss.fid = 8;
        let mut cut = Feature::new("cut", "Cut", 0, "moICE_c"); cut.fid = 9;
        let mut moved = Feature::new("moveface", "Move", 1, "moMoveFace_c");
        moved.move_selection = vec![(8, 11, false), (9, 10, false), (9, 14, false)];
        moved.move_translation = true;
        let prefix = json!({"features": [{"id": 2, "name": "Boss"}, {"id": 4, "name": "Cut"}]});
        let mut faces = vec![
            json!({"name":"F2:side:l1", "point":[1,0,0], "plane_normal":[1,0,0]}),
            json!({"name":"F4:side:l1", "point":[0,0,1], "plane_normal":[0,0,1]}),
            json!({"name":"F4:side:l2", "point":[0,1,1], "plane_normal":[0,0,1]}),
        ];
        let sources = [boss, cut];
        let candidates = move_face_candidates(&moved, &sources, &prefix, &faces);
        assert!(candidates.contains(&json!([[[0,0,1],[0,1,1]],1])));
        assert!(candidates.contains(&json!([[[0,0,1],[0,1,1]],-1])));
        assert!(!candidates.iter().any(|c| c[0].as_array().is_some_and(|a| a.len() == 3)));
        faces[2]["plane_normal"] = json!([0.6,0,0.8]);
        assert!(move_face_candidates(&moved, &sources, &prefix, &faces).is_empty());
        faces[0]["plane_normal"] = json!([0,0,1]);
        faces[2]["plane_normal"] = json!([0,0,-1]);
        assert!(move_face_candidates(&moved, &sources, &prefix, &faces).is_empty());
    }

    #[test]
    fn recorded_draft_faces_stay_on_the_recorded_plane_and_source() {
        let mut source = Feature::new("boss", "B", 0, "moExtrusion_c");
        source.fid = 8;
        let mut d = DraftRecord { points: vec![[30.0, 1.0, 0.0]], origin: [-5.0, 0.0, 0.0], pull: [-1.0, 0.0, 0.0], sources: vec![8] };
        let prefix = json!({"features": [{"id": 11, "name": "B"}]});
        let faces = vec![
            json!({"name":"F11:start#1", "point":[-1,0,0], "centroid":[-1,0,0], "plane_normal":[0,0,1]}),
            json!({"name":"F11:start#2", "point":[-4,0,0], "centroid":[-4,0,0], "plane_normal":[0,0,1]}),
            json!({"name":"F11:end", "point":[-4,0,9], "centroid":[-4,0,9], "plane_normal":[0,0,1]}),
            json!({"name":"F12:start", "point":[-5,0,0], "centroid":[-5,0,0], "plane_normal":[0,0,1]}),
        ];
        let got = recorded_draft_faces(&d, &[source.clone()], &prefix, &faces);
        assert_eq!(got.iter().map(|x| x[0][0].clone()).collect::<Vec<_>>(), vec![json!([-4,0,0]), json!([-1,0,0])]);
        assert_eq!((&got[0][1], &got[0][2]), (&json!([-5.0, 0.0, 0.0]), &json!([-1.0, 0.0, 0.0])));
        d.points.push([0.0, 0.0, 0.0]);
        assert!(recorded_draft_faces(&d, &[source], &prefix, &faces).is_empty());
    }

    #[test]
    fn planar_draft_candidates_require_perpendicular_prefix_faces() {
        let mut source = Feature::new("boss", "B", 0, "moExtrusion_c");
        source.fid = 8;
        let mut draft = Feature::new("draft", "D", 1, "moDraft_c");
        draft.draft_selection = Some((8, 1, 8));
        let prefix = json!({"features": [{"id": 11, "name": "B"}]});
        let mut faces = vec![json!({"name":"F11:start", "point":[0,0,0], "plane_normal":[0,0,1]}),
                             json!({"name":"F11:side:l1", "point":[1,0,1], "plane_normal":[1,0,0]})];
        assert_eq!(planar_draft_candidates(&draft, &[source.clone()], &prefix, &faces).len(), 2);
        faces[1]["plane_normal"] = Value::Null;
        assert!(planar_draft_candidates(&draft, &[source], &prefix, &faces).is_empty());
    }

    #[test]
    fn blind_extrude_ends_supply_a_consumed_neutral_plane() {
        let mut feature = json!({"type": "extrude", "sketch": 3, "extent": {
            "convention": "total_distance", "direction": "negative", "distance": "Depth"}});
        let prefix = json!({"features": [{"type": "sketch", "id": 3, "plane": {"plane": {
            "origin": [0, 0, 25.4], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}}}],
            "params": [{"name": "Depth", "expr": "101.6"}]});
        let ends = extrude_end_planes(&feature, &prefix);
        assert_eq!(ends.len(), 2);
        assert!((ends[1]["point"][2].as_f64().unwrap() + 76.2).abs() < 1e-9);
        feature["extent"]["through_all"] = json!(true);
        assert!(extrude_end_planes(&feature, &prefix).is_empty());
        feature["extent"]["through_all"] = Value::Null;
        feature["extent"]["start_offset"] = json!("2");
        assert!(extrude_end_planes(&feature, &prefix).is_empty());
    }

    #[test]
    fn consumed_mixed_neutral_also_tries_the_sides_extrusion_ends() {
        let mut side = Feature::new("boss", "Side", 0, "moExtrusion_c");
        side.fid = 8;
        let mut neutral = Feature::new("cut", "Neutral", 1, "moExtrusion_c");
        neutral.fid = 9;
        let mut draft = Feature::new("draft", "D", 2, "moDraft_c");
        draft.draft_selection = Some((8, 1, 9));
        let prefix = json!({"features": [
            {"id": 1, "type": "sketch", "plane": {"plane": {"origin": [0,0,127], "x_dir": [1,0,0], "y_dir": [0,1,0]}}},
            {"id": 2, "type": "sketch", "plane": {"plane": {"origin": [0,0,25.4], "x_dir": [1,0,0], "y_dir": [0,1,0]}}},
            {"id": 11, "name": "Side", "type": "extrude", "sketch": 1,
             "extent": {"convention": "total_distance", "direction": "positive", "distance": "152.4"}},
            {"id": 12, "name": "Neutral", "type": "extrude", "sketch": 2,
             "extent": {"convention": "total_distance", "direction": "negative", "distance": "101.6"}}]});
        let faces = [json!({"name": "F11:side:l1", "point": [2,0,150], "plane_normal": [1,0,0]})];
        let candidates = planar_draft_candidates(&draft, &[side, neutral], &prefix, &faces);
        assert_eq!(candidates.len(), 8);
        assert_eq!(candidates[0][1][2], 127.0);
    }

    #[test]
    fn only_a_hole_wizard_slot_may_cut_nothing() {
        let may = |kind: &str, cls: &str, op| super::may_cut_nothing(&crate::features::Feature::new(kind, "F", 0, cls), op);
        assert!(may("cut", "moHoleWzd_c", None) && !may("cut", "moICE_c", None));
        assert!(!may("cut", "moHoleWzd_c", Some("join")) && !may("boss", "moHoleWzd_c", None));
    }

    #[test]
    fn only_additive_extrudes_can_be_unchanged() {
        assert!(can_keep_unchanged_extrude("boss", None));
        assert!(can_keep_unchanged_extrude("cut", Some("join")));
        assert!(!can_keep_unchanged_extrude("cut", None));
        assert!(!can_keep_unchanged_extrude("boss", Some("cut")));
        assert!(extrude_unchanged(1e7, 1e7, "cut", None));
        assert!(!extrude_unchanged(1e7, 1e7 - 0.1, "cut", None));
        assert!(extrude_unchanged(1e7, 1e7 + 0.1, "boss", None));
    }

    #[test]
    fn hole_points_can_exclude_an_unflagged_origin() {
        let mut sk = Sketch::new("placement", 0);
        sk.points.extend([(1, (-1., -1.)), (2, (-1., 1.)), (3, (1., 1.)), (4, (1., -1.)), (5, (0., 0.))]);
        sk.point_flags.extend([(1, 4), (2, 3), (3, 2), (4, 3)]);
        let sets = hole_point_sets(&sk);
        assert_eq!(sets[0], [1, 2, 3, 4].into_iter().collect());
        assert!(sets.contains(&[3].into_iter().collect()));
        assert!(sets.contains(&[1, 2, 3, 4, 5].into_iter().collect()));
        assert!(sets.contains(&[1, 2, 3, 4].into_iter().collect()));
    }

    #[test]
    fn points_the_record_marks_as_placed_come_first() {
        let mut sk = Sketch::new("placement", 0);
        sk.points.extend([(1, (0., 0.)), (2, (1., 0.)), (3, (1., 0.)), (4, (2., 0.))]);
        sk.point_flags.extend([(1, 0), (2, 0), (3, 0), (4, 2)]);
        sk.placed_points = vec![1, 3];
        let sets = hole_point_sets(&sk);
        assert_eq!(sets[0], [1, 3].into_iter().collect());
        assert!(sets.contains(&[4].into_iter().collect()));
    }

    struct SplitFaceEvidence {
        faces: Value,
        bodies: Vec<String>,
    }

    impl crate::verify::Evaluator for SplitFaceEvidence {
        fn evaluate(&mut self, _design: &Value) -> Option<crate::verify::Eval> {
            Some(crate::verify::Eval { bodies: self.bodies.clone(), ..Default::default() })
        }
        fn edges(&mut self, _design: &Value) -> Option<Value> { None }
        fn faces(&mut self, _design: &Value) -> Option<Value> { Some(self.faces.clone()) }
        fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> { None }
        fn now(&self) -> f64 { 0.0 }
    }

    fn split_tools_from_faces(evidence: &mut SplitFaceEvidence) -> Vec<Value> {
        let mut sk = Sketch::new("Outline", 0);
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "synthetic", false);
        sk.points.extend([(1, (0., 0.)), (2, (0.01, 0.)), (3, (0., 0.01))]);
        sk.lines = vec![(1, 2), (2, 3), (3, 1)];
        let mut sketch = Feature::new("sketch", "Outline", 0, "sketch");
        sketch.sketch = Some(sk);
        let mut base = Feature::new("boss", "Base", 1, "boss");
        base.profile = Some("Outline".into());
        base.depth_mm = Some(10.);
        base.fid = 11;
        let mut split = Feature::new("split", "Split", 2, "split");
        split.mirror_face = Some(crate::features::FaceRef { side: true, fid: 11, v: 4 });
        let mut feats = vec![sketch, base, split.clone()];
        let mut ctx = Ctx {
            name: "test".into(), feats: &mut feats, planes: HashMap::new(),
            constraints: false, dimensions_only: false, ev: evidence, placing: None, rf: None, deadline: Rc::new(std::cell::Cell::new(10.0)),
            last_deadline: 10.0, out: Outcome::default(), relax_box: false, box_blocked: false,
            unsupported: HashMap::new(), reach: None, deepest: 0, fails: HashMap::new(),
            reference: json!({}), ref_faces: None, by_surfaces: false, ref_planes: None, dead_ends: HashMap::new(), missed: HashMap::new(), ref_edges: None, ref_edge_lengths: Vec::new(),
            solid: false, solid_wanted: false, first_until: 0.0, deep_at: 0.0, patience: 0.0,
            unclosed: HashSet::new(), by_curves: HashSet::new(), closed: HashSet::new(), hopeless: None, left_out: vec![], left_out_sets: HashMap::new(), instead: None, turns: 2, turning: false, flips: MASS_FLIPS, refused: HashSet::new(), refused_until: 0.0, keep_partial: false, best: None,
        };
        split_face_tools(&mut ctx, &split, &Choices::new(), &Picks::new())
    }

    #[test]
    fn curved_split_needs_one_face_and_one_body() {
        let curved = json!({"name": "F2:side:c1", "plane_normal": null,
                            "surface_type": "cylinder", "point": [2, 0, 3]});
        let mut evidence = SplitFaceEvidence { faces: json!([curved]), bodies: vec!["Base".into()] };
        assert_eq!(split_tools_from_faces(&mut evidence), vec![json!({"tool": {"body": "Base", "point": [2, 0, 3]}})]);
        evidence.bodies.push("Other".into());
        assert!(split_tools_from_faces(&mut evidence).is_empty());
        evidence.bodies.pop();
        evidence.faces = json!([curved, {"name": "F2:side:l1", "plane_normal": [1, 0, 0],
                                        "centroid": [0, 0, 0], "surface_type": "plane"}]);
        assert!(split_tools_from_faces(&mut evidence).is_empty());
    }

    struct EvalAll;

    #[test]
    fn an_end_is_looked_for_on_the_body_before_the_feature() {
        let feats = ["Sketch1", "Boss1", "Sketch2", "Cut1", "Sketch3", "Boss2"].map(|n| Feature::new("boss", n, 0, ""));
        let order = |names: &[&str]| -> Vec<Feature> { names.iter().map(|n| Feature::new("boss", n, 0, "")).collect() };
        assert_eq!(last_before(&feats, &order(&["Boss1", "Cut1", "Boss2"]), 1).as_deref(), Some("Sketch2"));
        assert_eq!(last_before(&feats, &order(&["Boss1", "Cut1", "Boss2"]), 2).as_deref(), Some("Sketch3"));
        // Boss2, built out of turn, has to be in the body
        assert_eq!(last_before(&feats, &order(&["Boss1", "Boss2", "Cut1"]), 2), None);
    }

    #[test]
    fn a_reference_without_volume_stops_a_tree_that_makes_a_solid() {
        let f = |kind: &str| Feature::new(kind, kind, 0, "");
        let open = Eval { volume: Some(-0.0), area: Some(100.0), ..Default::default() };
        let solid = json!({"features": [{"type": "import", "step": "#1=MANIFOLD_SOLID_BREP('',#2);"}]});
        let sheet = json!({"features": [{"type": "import", "step": "#1=SHELL_BASED_SURFACE_MODEL('',(#2));"}]});
        let why = |feats: &[Feature], r: &Value, e: &Eval| reference_has_no_volume(feats, r, e);
        assert!(why(&[f("boss")], &solid, &open).unwrap().contains("closed solid"));
        assert!(why(&[f("boss"), f("deletebody")], &solid, &open).is_some());
        assert!(why(&[f("revolve")], &sheet, &Eval::default()).unwrap().contains("surfaces without a volume"));
        assert!(why(&[f("boss"), f("deletebody")], &sheet, &open).is_none());
        assert!(why(&[f("import"), f("sketch")], &solid, &open).is_none());
        assert!(why(&[f("boss")], &solid, &Eval { volume: Some(5.0), ..open.clone() }).is_none());
    }

    #[test]
    fn helical_search_requires_a_solid_reference() {
        let mut f = Feature::new("sweepcut", "Cut", 0, "");
        let open = Eval { volume: Some(0.0), area: Some(100.0), ..Default::default() };
        let solid = Eval { volume: Some(100.0), ..open.clone() };
        assert!(!helix_needs_solid_reference(&[f.clone()], &open));
        f.helix = Some((1.2, 2.0));
        assert!(!helix_needs_solid_reference(&[f.clone()], &open));
        f.path = Some("Path".into());
        f.profile = Some("Section".into());
        assert!(!helix_needs_solid_reference(&[f.clone()], &open));
        let mut path = Feature::new("sketch", "Path", 1, "");
        let mut sk = Sketch::new("Path", 0);
        sk.points.insert(1, (0.0, 0.0));
        sk.circles.push((1, 0.003));
        path.sketch = Some(sk.clone());
        let mut section = Feature::new("sketch", "Section", 2, "");
        section.sketch = Some(sk);
        assert!(helix_needs_solid_reference(&[f.clone(), path.clone(), section.clone()], &open));
        assert!(helix_needs_solid_reference(&[f.clone(), path.clone(), section.clone()], &Eval::default()));
        let mut unrelated = f.clone();
        unrelated.kind = "sketch".into();
        assert!(!helix_needs_solid_reference(&[unrelated, path.clone(), section.clone()], &open));
        assert!(!helix_needs_solid_reference(&[f, path, section], &solid));
    }

    impl crate::verify::Evaluator for EvalAll {
        fn evaluate(&mut self, _design: &Value) -> Option<crate::verify::Eval> {
            Some(crate::verify::Eval { volume: Some(100.0), area: Some(100.0), ..Default::default() })
        }
        fn edges(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn faces(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> { Some(0.0) }
        fn now(&self) -> f64 { 0.0 }
    }

    struct RejectShape;
    impl crate::verify::Evaluator for RejectShape {
        fn evaluate(&mut self, _design: &Value) -> Option<crate::verify::Eval> {
            Some(crate::verify::Eval { volume: Some(100.0), area: Some(100.0), ..Default::default() })
        }
        fn edges(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn faces(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> { None }
        fn now(&self) -> f64 { 0.0 }
    }

    #[test]
    fn through_all_after_import_does_not_use_previous_feature() {
        let mut imported = Feature::new("import", "Imported Body", 0, "moBaseBody_c");
        imported.import_body = Some(vec![]);
        let mut sketch = Sketch::new("Sketch1", 1);
        sketch.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut sk = Feature::new("sketch", "Sketch1", 1, "moProfileFeature_c");
        sk.sketch = Some(sketch);
        let mut boss = Feature::new("boss", "Boss-Extrude1", 2, "moExtrusion_c");
        boss.profile = Some("Sketch1".into());
        boss.through_all = true;
        let mut feats = vec![imported, sk, boss];
        let _ = rebuild(&mut feats, &json!({"features": []}), "t", &mut EvalAll);
    }

    #[test]
    fn rebuild_cannot_accept_when_the_shape_check_fails() {
        let mut sketch = Sketch::new("Sketch1", 0);
        sketch.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut sk = Feature::new("sketch", "Sketch1", 0, "moProfileFeature_c");
        sk.sketch = Some(sketch);
        let mut boss = Feature::new("boss", "Boss-Extrude1", 1, "moExtrusion_c");
        boss.profile = Some("Sketch1".into());
        boss.depth_mm = Some(10.0);
        let mut feats = vec![sk, boss];
        let (built, _) = rebuild(&mut feats, &json!({"features": []}), "Box", &mut RejectShape);
        assert!(built.is_none());
    }

    struct ShapeEvidence {
        difference: Option<f64>,
        shifted_face: bool,
        /// mm³ the candidate lacks, whatever its differences say
        short: f64,
    }

    impl Evaluator for ShapeEvidence {
        fn evaluate(&mut self, design: &Value) -> Option<Eval> {
            let volume = if design["id"] == "candidate" { 1000.0 - self.short } else { 1000.0 };
            Some(crate::verify::eval_from(&json!({
                "total": {"volume_mm3": volume, "area_mm2": 600.0},
                "bodies": [{"name": "Body", "volume_mm3": volume,
                    "bbox": {"min": [0, 0, 0], "max": [10, 10, 10]},
                    "center_of_mass": [5, 5, 5]}],
                "timeline": []
            })))
        }
        fn edges(&mut self, _design: &Value) -> Option<Value> { None }
        fn faces(&mut self, design: &Value) -> Option<Value> {
            let x = if self.shifted_face && design["id"] == "candidate" { 8 } else { 5 };
            Some(json!([{"exact": true, "area": 100, "centroid": [x, 5, 0],
                "plane_normal": [0, 0, 1]}]))
        }
        fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> {
            self.difference
        }
        fn now(&self) -> f64 { 0.0 }
    }

    fn judge_shape_evidence(evidence: &mut ShapeEvidence) -> bool {
        let reference = json!({"id": "reference"});
        let rf = evidence.evaluate(&reference);
        let mut feats = vec![];
        let mut ctx = Ctx {
            name: "test".into(), feats: &mut feats, planes: HashMap::new(),
            constraints: true, dimensions_only: false, ev: evidence, placing: None, rf, deadline: Rc::new(std::cell::Cell::new(10.0)),
            last_deadline: 10.0, out: Outcome::default(), relax_box: false, box_blocked: false,
            unsupported: HashMap::new(), reach: None, deepest: 0, fails: HashMap::new(),
            reference, ref_faces: None, by_surfaces: false, ref_planes: None, dead_ends: HashMap::new(), missed: HashMap::new(), ref_edges: None, ref_edge_lengths: Vec::new(),
            solid: false, solid_wanted: false, first_until: 0.0, deep_at: 0.0, patience: 0.0,
            unclosed: HashSet::new(), by_curves: HashSet::new(), closed: HashSet::new(), hopeless: None, left_out: vec![], left_out_sets: HashMap::new(), instead: None, turns: 2, turning: false, flips: MASS_FLIPS, refused: HashSet::new(), refused_until: 0.0, keep_partial: false, best: None,
        };
        let as_found = ctx.judge(&json!({"id": "candidate"}));
        // the same evidence decides where the design is placed for delivery first, and the placed
        // design is the one that was checked
        let placing = |d: &Value, _: &[Feature]| json!({"id": d["id"], "placed": true});
        ctx.placing = Some(&placing);
        assert_eq!(ctx.judge(&json!({"id": "candidate"})), as_found);
        assert_eq!(ctx.out.checked, as_found.then(|| json!({"id": "candidate", "placed": true})));
        // one that matches only before it is placed is no match
        ctx.out.checked = None;
        let spoiling = |_: &Value, _: &[Feature]| json!({"id": "candidate"});
        ctx.placing = Some(&spoiling);
        assert_eq!(ctx.judge(&json!({"id": "other"})), as_found);
        assert_eq!(ctx.out.checked.is_some(), as_found);
        as_found
    }

    #[test]
    fn judge_requires_geometric_evidence_even_when_all_metrics_match() {
        assert!(!judge_shape_evidence(&mut ShapeEvidence { difference: None, shifted_face: true, short: 0.0 }));
        assert!(!judge_shape_evidence(&mut ShapeEvidence { difference: Some(2.0), shifted_face: false, short: 0.0 }));
        assert!(judge_shape_evidence(&mut ShapeEvidence { difference: Some(0.0), shifted_face: false, short: 0.0 }));
        assert!(judge_shape_evidence(&mut ShapeEvidence { difference: None, shifted_face: false, short: 0.0 }));
    }

    /// Half a thousandth of the volume left either way is a small slot or hole missing or
    /// elsewhere, within the 0.1 % the totals are compared in; rounding leaves far less.
    #[test]
    fn judge_rejects_a_small_feature_the_differences_leave() {
        assert!(!judge_shape_evidence(&mut ShapeEvidence { difference: Some(0.5), shifted_face: false, short: 0.0 }));
        assert!(judge_shape_evidence(&mut ShapeEvidence { difference: Some(0.005), shifted_face: false, short: 0.0 }));
    }

    /// A candidate 0.04 mm³ short (4e-5 of its volume) whose differences both come back as
    /// nothing: the differences add up to at least the gap between the volumes, so the boolean
    /// missed it.
    #[test]
    fn judge_rejects_a_volume_gap_the_differences_miss() {
        assert!(!judge_shape_evidence(&mut ShapeEvidence { difference: Some(0.0), shifted_face: false, short: 0.04 }));
        assert!(!judge_shape_evidence(&mut ShapeEvidence { difference: None, shifted_face: false, short: 0.04 }));
    }

    struct AcceptInspectedShape;
    impl crate::verify::Evaluator for AcceptInspectedShape {
        fn evaluate(&mut self, design: &Value) -> Option<crate::verify::Eval> { EvalAll.evaluate(design) }
        fn edges(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn faces(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> { None }
        fn shape_matches(&mut self, _reference: &Value, _candidate: &Value) -> bool { true }
        fn now(&self) -> f64 { 0.0 }
    }

    #[test]
    fn timed_evaluator_forwards_the_hosts_shape_check() {
        let mut inner = AcceptInspectedShape;
        let mut timed = Timed { inner: &mut inner, deadline: Rc::new(std::cell::Cell::new(10.0)), seen: HashMap::new(), evals: HashMap::new(), built: vec![], unlike: HashSet::new(), hits: 0, misses: 0 };
        assert!(timed.shape_matches(&json!({}), &json!({})));
    }

    #[test]
    fn a_sketch_is_turned_alone_and_with_one_later_extrusion_reversed() {
        let plane = json!({"type": "custom", "plane": {"origin": [0, 0, 0], "x_dir": [1.0, 0.0, 0.0], "y_dir": [0.0, 1.0, 0.0]}});
        let d = json!({"features": [{"type": "sketch", "plane": plane}, {"type": "extrude", "extent": {"direction": "positive"}},
                                    {"type": "extrude", "extent": {"direction": "symmetric"}}]});
        let turns = turns_of(&d);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0]["features"][0]["plane"]["plane"]["x_dir"], json!([-1.0, 0.0, 0.0]));
        assert_eq!(turns[1]["features"][1]["extent"]["direction"], "negative");
        let eval = |com: f64| Eval { volume: Some(1.0), area: Some(6.0), lo: Some([0.0; 3]), hi: Some([1.0; 3]), com: Some([0.5, 0.5, com]), ..Eval::default() };
        assert!(elsewhere(&eval(0.4), &eval(0.6)));
        assert!(!elsewhere(&eval(0.6), &eval(0.6)));
    }

    #[test]
    fn product_is_lazy_and_ordered() {
        let mut p = Product::new(vec![2, 2]);
        assert_eq!(p.next(), Some(vec![0, 0]));
        assert_eq!(p.next(), Some(vec![0, 1]));
        assert_eq!(p.next(), Some(vec![1, 0]));
        assert_eq!(p.next(), Some(vec![1, 1]));
        assert_eq!(p.next(), None);
        assert_eq!(Product::new(vec![0]).next(), None);
        let mut empty = Product::new(vec![]);
        assert_eq!(empty.next(), Some(vec![]));
        assert_eq!(empty.next(), None);
    }
}

#[cfg(test)]
mod both_ways_spans_tests {
    use super::*;

    #[test]
    fn from_offset_does_not_turn_through_all_into_a_finite_span() {
        let offset_mm = 7.5;
        let through_all = Feature { kind: "cut".into(), through_all: true, ..Default::default() };
        let unknown_finite = Feature { kind: "cut".into(), through_all: false, ..Default::default() };
        let known_finite = Feature { kind: "cut".into(), through_all: false, depth_mm: Some(12.0), ..Default::default() };
        assert_eq!(from_offset_span(&through_all, offset_mm), None);
        assert_eq!(from_offset_span(&unknown_finite, offset_mm), Some(offset_mm));
        assert_eq!(from_offset_span(&known_finite, offset_mm), None);
    }

    #[test]
    fn equal_opposing_depths_are_tried_before_one_sided_choices() {
        let mut f = Feature { kind: "boss".into(), both_ways: true, depth_mm: Some(6.25),
                              depth_sides_mm: vec![("D1".into(), 1, 6.25), ("D2".into(), -1, 6.25)],
                              ..Default::default() };
        let usual = ["positive", "negative", "symmetric"];
        assert_eq!(extrude_order(&f, usual), ["symmetric", "positive", "negative"]);
        assert_eq!(extrude_spans(&f, "symmetric", &[], &HashMap::new()), vec![Some(12.5), None]);
        assert_eq!(extrude_spans(&f, "positive", &[], &HashMap::new()), vec![None]);
        f.depth_sides_mm[1].1 = 1;
        assert_eq!(extrude_order(&f, usual), usual);
        f.depth_sides_mm[1].1 = -1;
        f.depth_sides_mm[1].2 = 4.0;
        assert_eq!(extrude_order(&f, usual), usual);
        f.depth_sides_mm[1].2 = f64::NAN;
        assert_eq!(extrude_order(&f, usual), usual);
    }

    #[test]
    fn short_arcs_are_tried_before_unresolved_long_sweeps() {
        assert_eq!(arc_orders(&[]), vec![None]);
        assert_eq!(arc_orders(&[1, 3]), vec![None, Some(vec![1, 3]), Some(vec![1]), Some(vec![3])]);
    }

    #[test]
    fn an_arcs_record_says_which_way_to_try_first() {
        let mut sk = half_round();
        let (from, to) = design::arc_ends_at(&sk, 0);
        sk.arc_senses.insert((from, to, 5));
        assert!(recorded_long(&sk, &[0]).is_empty());
        sk.arc_senses = [(to, from, 5)].into_iter().collect();
        assert_eq!(recorded_long(&sk, &[0]), [0]);
    }

    /// A 20 x 20 mm window with a half-round of 5 mm radius in the middle of its right side.
    fn half_round() -> Sketch {
        let mut sk = Sketch::default();
        for (p, at) in [(1, (0.0, -0.005)), (7, (0.02, -0.005)), (2, (0.02, 0.0)), (3, (0.02, 0.01)), (8, (0.02, 0.015)), (4, (0.0, 0.015)), (5, (0.02, 0.005)), (6, (0.5, 0.5))] {
            sk.points.insert(p, at);
        }
        sk.lines = vec![(1, 7), (7, 2), (3, 8), (8, 4), (4, 1)];
        sk.arcs = vec![(2, 3, 5)];
        sk
    }

    const FRONT: crate::features::Frame = ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);

    fn rim(side: f64, height: f64) -> ([f64; 3], [f64; 3], [f64; 3]) {
        ([20.0, 0.0, height], [20.0, 10.0, height], [20.0 + side * 5.0, 5.0, height])
    }

    #[test]
    fn drawn_points_leave_out_arc_centres_and_relation_points() {
        let mut sk = half_round();
        assert_eq!(drawn_points(&sk).len(), 6);
        sk.arcs.clear();
        sk.circles.push((5, 0.001));
        assert!(drawn_points(&sk).contains(&(0.02, 0.005)) && !drawn_points(&sk).contains(&(0.5, 0.5)));
        sk.circles.clear();
        sk.lines.clear();
        assert_eq!(drawn_points(&sk).len(), 8);
    }

    #[test]
    fn a_half_round_goes_the_way_the_parts_edge_does() {
        let mut sk = half_round();
        assert_eq!(design::short_arcs(&sk), [0]);
        let drawn = if design::arc_ends_at(&sk, 0).0 == 2 { 1.0 } else { -1.0 };
        assert!(turned_arcs(&sk, &FRONT, &[0], &[rim(drawn, -3.0)]).is_empty());
        assert_eq!(turned_arcs(&sk, &FRONT, &[0], &[rim(-drawn, -3.0)]), [0]);
        assert!(turned_arcs(&sk, &FRONT, &[0], &[]).is_empty());
        assert!(turned_arcs(&sk, &FRONT, &[0], &[rim(1.0, 0.0), rim(-1.0, 0.0)]).is_empty());
        assert!(turned_arcs(&sk, &FRONT, &[0], &[([20.0, 0.0, 0.0], [20.0, 10.0, 0.0], [20.0 - drawn * 5.0, 5.0, 1.0])]).is_empty());
        sk.long_arcs.insert(0);
        assert_eq!(turned_arcs(&sk, &FRONT, &[0], &[rim(drawn, -3.0)]), [0]);
    }

    #[test]
    fn outline_is_found_at_the_height_the_part_has_it() {
        let sk = half_round();
        let edges = [([0.0, -5.0, -3.4], [20.0, -5.0, -3.4], [10.0, -5.0, -3.4]), rim(1.0, -3.4)];
        assert!((outline_on_edges(&sk, &FRONT, -3.4, &edges) - 20.0 - 2.0 * 50f64.sqrt()).abs() < 1e-9);
        assert_eq!(outline_on_edges(&sk, &FRONT, -1.2, &edges), 0.0);
        assert_eq!(outline_on_edges(&sk, &FRONT, 3.4, &edges), 0.0);
    }

    #[test]
    fn a_pattern_of_a_pattern_repeats_the_original_too() {
        let f = |kind: &str, name: &str, sources: &[&str]| {
            let mut f = Feature::new(kind, name, 1, "");
            f.sources = sources.iter().map(|s| s.to_string()).collect();
            f
        };
        let built = [f("boss", "base", &[]), f("hole", "hole", &[]), f("pattern", "row", &["hole"]), f("cut", "other", &[]), f("pattern", "grid", &["row"])];
        assert_eq!(with_originals(&["grid".to_string()], &built), ["hole", "row", "grid"]);
        assert_eq!(mirror_targets(&f("mirror", "last", &["row"]), &built)[..2], [json!(["hole", "row"]), json!(["row"])]);
    }

    #[test]
    fn a_small_hole_copied_elsewhere_is_another_solid() {
        let at = |x: f64| geometry_key(&Eval {
            volume: Some(4000.0), area: Some(900.0), lo: Some([0.0; 3]), hi: Some([200.0, 100.0, 3.0]), com: Some([x, 50.0, 1.5]),
            ..Default::default()
        });
        assert!(at(100.0) == at(100.006));
        assert!(at(100.0).of_copies() != at(100.006).of_copies());
        assert!(at(100.0).of_copies() == at(100.0 + 1e-9).of_copies());
    }

    #[test]
    fn copies_are_told_apart_by_the_parts_own_edges() {
        // a hole's rim starts anywhere on its circle; a rim elsewhere or of another size is not it
        let rim = |x: f64, r: f64, turn: f64| {
            let (s, c) = turn.sin_cos();
            ([x + r * c, r * s, 0.0], [x + r * c, r * s, 0.0], [x - r * c, -r * s, 0.0])
        };
        let len = |r: f64| Some(2.0 * std::f64::consts::PI * r);
        let line = ([0.0; 3], [8.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
        let own = edge_places(&[rim(10.0, 2.0, 0.0), rim(20.0, 2.0, 0.0), line], &[len(2.0), len(2.0), Some(8.0)]);
        let count = |e: &[_], l: &[_]| edges_in_common(&edge_places(e, l), &own);
        assert_eq!(count(&[rim(10.0, 2.0, 1.0), rim(20.0, 2.0, 2.0), line], &[len(2.0), len(2.0), Some(8.0)]), 3);
        assert_eq!(count(&[rim(10.0, 2.0, 1.0), rim(-20.0, 2.0, 2.0)], &[len(2.0), len(2.0)]), 1);
        assert_eq!(count(&[rim(10.0, 3.0, 1.0)], &[len(3.0)]), 0);
    }

    #[test]
    fn reference_edges_rank_the_matching_sketch_frame_first() {
        let mut sk = crate::features::Sketch::default();
        sk.points.insert(1, (0.0, 0.0));
        sk.points.insert(2, (0.01, 0.0));
        sk.lines.push((1, 2));
        let matching = ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);
        let shifted = (matching.0, [0.0, 0.01, 0.0]);
        let edges = [([0.0; 3], [10.0, 0.0, 0.0], [5.0, 0.0, 0.0])];
        assert!(edge_alignment_rank(&sk, &matching, &edges) < edge_alignment_rank(&sk, &shifted, &edges));
    }

    #[test]
    fn sketch_owned_plane_reference_wins_a_tie() {
        assert!(plane_source_rank("plane reference after it: face") < plane_source_rank("plane reference before it: face"));
        assert_eq!(plane_source_rank("rotation in the plane reference"), 0);
    }

    #[test]
    fn single_and_paired_frame_changes_precede_the_product() {
        let pcs: Vec<_> = PlaneSets::new(&[vec![2, 0], vec![1, 0], vec![3, 2, 0]], true).collect();
        assert_eq!(&pcs[..6], &[vec![2, 1, 3], vec![2, 1, 2], vec![2, 1, 0],
                                vec![2, 0, 3], vec![0, 1, 3], vec![2, 0, 2]]);
        assert_eq!(pcs.len(), 12);
        assert_eq!(pcs.iter().collect::<HashSet<_>>().len(), 12);
        assert_eq!(PlaneSets::new(&[], true).collect::<Vec<_>>(), vec![Vec::<usize>::new()]);
        assert_eq!(PlaneSets::new(&[vec![0], vec![]], true).count(), 0);
    }

    /// The sets tried where every one with the first sketch's first frame, then every one with its
    /// second and the second sketch's first, is known to stop short.
    #[test]
    fn frames_that_change_nothing_are_passed_over_together() {
        for guided in [false, true] {
            // far more sets than could be skipped one by one
            let orders = vec![vec![1, 0]; 60];
            let mut sets = PlaneSets::new(&orders, guided);
            let mut tried = Vec::new();
            while let Some(pc) = sets.next() {
                if pc[0] == 1 {
                    sets.skip_past(Some(0));
                    continue;
                }
                if pc[1] == 1 {
                    sets.skip_past(Some(1));
                    continue;
                }
                tried.push(pc);
                if tried.len() == 2 {
                    break;
                }
            }
            let mut first = vec![1; 60];
            (first[0], first[1]) = (0, 0);
            assert!(tried.contains(&first), "guided {guided}");
            // nothing any frame could change: no set is left
            sets.skip_past(None);
            assert_eq!(sets.next(), None);
        }
    }

    #[test]
    fn whether_a_profile_closes_depends_on_how_it_is_drawn_alone() {
        let f = Feature { profile: Some("Sketch2".into()), ..Feature::new("cut", "Cut1", 0, "") };
        let (mut a, mut b): (Choices, Choices) = (HashMap::new(), HashMap::new());
        a.insert("Cut1".into(), json!(["positive", null]));
        b.insert("Cut1".into(), json!(["negative", null]));
        let p = Picks::new();
        let key = profile_key(&f, &a, &p);
        assert_eq!(key, profile_key(&f, &b, &p.with("start:Cut1", json!(5.0)).with("flipside:Cut1", json!(true)).with("drop:Cut0", json!(["c1"]))));
        for way in ["drop:Cut1", "thin:Cut1", "outer:Cut1", "long:Sketch2", "profile_lines:Sketch2"] {
            assert_ne!(key, profile_key(&f, &a, &p.with(way, json!(["c1"]))), "{way}");
        }
        let failed = |m: &str| Eval { errors: vec![m.into()], ..Eval::default() };
        assert!(never_closes(&f, &failed("Sketch2 has no closed profiles: 2 ends of its curves touch no other curve")));
        assert!(!never_closes(&f, &failed("Sketch1 has no closed profiles: 2 ends of its curves touch no other curve")));
        assert!(!never_closes(&f, &failed("through all needs a body to cut")));
        let g = Feature { regions: Some(vec![]), ..f.clone() };
        for (m, want) in [("unknown profile inside `a1`, right of `l1` in Sketch2", true), ("unknown profile left of `l1` in Sketch2", true),
                          ("unknown profile `l1` in Sketch2", false), ("through all needs a body to cut", false)] {
            assert_eq!((sides_unknown(&g, &failed(m)), sides_unknown(&f, &failed(m))), (want, false), "{m}");
        }
    }

    #[test]
    fn a_body_still_to_be_moved_is_not_held_to_the_parts_box() {
        let feats = [Feature::new("boss", "B", 0, ""), Feature::new("move", "M", 0, ""), Feature::new("cut", "C", 0, "")];
        assert!(moved_after(&feats, "B"));
        assert!(!moved_after(&feats, "C"));
        let order = vec![feats[0].clone(), feats[2].clone()];
        let no = || vec![false; 2];
        let sh = Shared { holes_after: vec![None, None], flat: no(), order, adds: vec![], likely: vec![], first_scale: 2, cut_after: no(), add_after: no(),
            fold_after: no(), takes_only: no(), move_after: vec![true, false] };
        let rf = Eval::default();
        assert!(sh.box_rf(Some(&rf), 0, false).is_none());
        assert!(sh.box_rf(Some(&rf), 1, false).is_some());
    }

    #[test]
    fn a_build_too_small_for_what_is_still_to_come_is_given_up_without_a_scale() {
        let shared = |kinds: &[&str], adds: Vec<Option<f64>>| {
            let n = kinds.len();
            Shared { holes_after: vec![None; n].into_iter().map(|_: Option<()>| None).collect(), flat: vec![false; n], adds, likely: vec![],
                order: kinds.iter().map(|k| Feature::new(k, k, 0, "")).collect(), first_scale: kinds.iter().position(|k| *k == "scale").unwrap_or(n),
                cut_after: vec![false; n], add_after: vec![false; n], fold_after: vec![false; n], takes_only: vec![false; n], move_after: vec![false; n] }
        };
        let of = |v: f64| Eval { volume: Some(v), ..Eval::default() };
        let part = of(100.0);
        let sh = shared(&["boss", "fillet"], vec![None, Some(5.0), Some(0.0)]);
        assert!(!sh.reachable(Some(&part), &of(90.0), 0));
        assert!(sh.reachable(Some(&part), &of(96.0), 0));
        assert!(sh.reachable(Some(&part), &of(900.0), 0));
        assert!(!sh.reachable(Some(&part), &of(96.0), 1));
        // likely too little or too much for what follows
        let near = Shared { likely: vec![(None, None), (Some(5.0), Some(8.0)), (Some(0.0), Some(0.0))], ..shared(&["cut", "hole"], vec![]) };
        assert_eq!([90.0, 96.0, 107.0, 109.0].map(|v| near.unlikely(100.0, v, 0)), [true, false, false, true]);
        assert!(!Shared { likely: vec![(None, None); 3], ..shared(&["cut", "hole"], vec![]) }.unlikely(100.0, 1.0, 0));
        assert!(!Shared { likely: vec![(Some(0.0), Some(0.0)); 3], ..shared(&["cut", "scale"], vec![]) }.unlikely(100.0, 1.0, 0));
        // nothing known of what follows, or a scale still to come: it goes on
        assert!(shared(&["boss", "dome"], vec![None, None, Some(0.0)]).reachable(Some(&part), &of(1.0), 0));
        assert!(shared(&["boss", "scale"], vec![Some(0.0); 3]).reachable(Some(&part), &of(1.0), 0));
    }

    #[test]
    fn a_round_can_fill_corners_but_no_more_than_its_size_allows() {
        let face = |v| crate::features::FaceRef { side: true, fid: 1, v };
        let mut f = Feature { radius_mm: Some(2.0), edges: vec![(face(1), face(2)), (face(2), face(3))], ..Feature::new("fillet", "F", 0, "") };
        assert!((rounds_fill(&f, 10.0).unwrap() - 2.0 * std::f64::consts::PI * 10.0 * 2.0).abs() < 1e-9);
        f.chamfer_deg = Some(60.0);
        assert!((rounds_fill(&f, 10.0).unwrap() - 2.0 * std::f64::consts::PI * 10.0 * 6.0).abs() < 1e-9);
        // as is likely: on the part's longest edges
        assert!((round_changes(&f, &[5.0, 3.0, 1.0]).unwrap() - 8.0 * 12.0 * 0.25).abs() < 1e-9);
        assert!((round_changes(&f, &[5.0]).unwrap() - 10.0 * 12.0 * 0.25).abs() < 1e-9);
        assert_eq!(round_changes(&f, &[]), None);
        f.edges.clear();
        assert_eq!(rounds_fill(&f, 10.0), None);
        let mut p = Feature::new("pattern", "P", 0, "");
        p.sources = vec!["C".into()];
        let order = |kind: &str, p: &Feature| vec![Feature::new(kind, "C", 0, ""), p.clone()];
        assert!(copies_nothing_added(&order("cut", &p), 1));
        assert!(!copies_nothing_added(&order("boss", &p), 1));
        assert!(!copies_nothing_added(&order("fillet", &p), 1));
        p.sources.clear();
        assert!(!copies_nothing_added(&order("cut", &p), 1));
    }

    #[test]
    fn a_dead_end_holds_whatever_is_chosen_after_it() {
        let s = Stuck { arcs: vec![("arcs:A".into(), None)], frames: vec![(0, 2), (1, 0)], revolves: vec![(0, 1)] };
        let arcs = |k: &str| vec![(k.to_string(), vec![3])];
        assert!(s.holds(&[2, 0, 5], &arcs("arcs:Later"), &[1, 7]));
        assert!(!s.holds(&[2, 0, 5], &arcs("arcs:A"), &[1, 7]));
        assert!(!s.holds(&[2, 1, 5], &[], &[1, 7]));
        assert!(!s.holds(&[2, 0, 5], &[], &[0, 7]));
        assert_eq!(s.last_frame(), Some(1));
    }

    #[test]
    fn ordinary_parts_keep_cartesian_plane_order() {
        let orders = vec![vec![2, 0], vec![1, 0], vec![3, 2]];
        assert_eq!(PlaneSets::new(&orders, false).take(4).collect::<Vec<_>>(),
                   vec![vec![2,1,3], vec![2,1,2], vec![2,0,3], vec![2,0,2]]);
        assert_eq!(PlaneSets::new(&orders, true).take(2).collect::<Vec<_>>(),
                   vec![vec![2,1,3], vec![2,1,2]]);
    }

    #[test]
    fn conflicting_extrude_name_is_tried_before_class() {
        let mut f = Feature::new("cut", "Boss-Extrude", 1, "moCutExtrude_c");
        f.alt_kind = Some("boss".into());
        assert_eq!(extrude_ops(&f, false), vec![Some("join"), None]);
        assert_eq!(extrude_ops(&f, true), vec![None]);
        f.alt_kind = Some("cut".into());
        assert_eq!(extrude_ops(&f, false), vec![Some("cut"), None]);
        f.alt_kind = None;
        assert_eq!(extrude_ops(&f, false), vec![None]);
    }

    /// Only features that can't add material let a build that is already too small be given up.
    #[test]
    fn a_build_with_too_little_material_is_given_up_before_cuts_only() {
        let f = |kind: &str| Feature { kind: kind.into(), ..Default::default() };
        assert!(only_takes_away(&[]));

        // holes alone: each point's widest circle, as long as the box is along them
        let mut sk = Sketch::new("Points", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.0)), (3, (0.02, 0.0)), (4, (0.03, 0.0)), (5, (0.04, 0.0))]);
        sk.lines = vec![(4, 5)];
        let mut points = f("sketch");
        points.name = "Points".into();
        points.sketch = Some(sk);
        let mut hole = f("hole");
        hole.profile = Some("Points".into());
        hole.hole.insert("diameter".into(), json!(2.0));
        hole.hole.insert("cb_diameter".into(), json!(4.0));
        let feats = [points, hole.clone()];
        let drilled = holes_only(&feats, &feats).unwrap();
        assert!(drilled.len() == 1 && drilled[0].along.is_empty());
        assert!((drilled[0].area - 4.0 * std::f64::consts::PI * 4.0).abs() < 1e-9, "{}", drilled[0].area);
        let mut placed = feats.clone();
        placed[0].sketch.as_mut().unwrap().add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        assert_eq!(holes_only(&placed, &placed).unwrap()[0].along, [crate::features::FRONT[2]]);
        // (on a 3D sketch's points it may run another way)
        placed[0].sketch.as_mut().unwrap().planes[0].1 = "a 3D sketch's plane".into();
        assert!(holes_only(&placed, &placed).unwrap()[0].along.is_empty());
        assert!(holes_only(&[], &feats).is_some_and(|h| h.is_empty()));
        for kind in ["cut", "fillet", "pattern", "mirror", "shell", "boss", "deletebody"] {
            assert!(holes_only(&[f(kind)], &feats).is_none(), "{kind}");
        }
        let mut slot = hole.clone();
        slot.hole.insert("slot_length".into(), json!(9.0));
        assert!(holes_only(&[slot], &feats).is_none());
        hole.hole.shift_remove("diameter");
        hole.hole.insert("cb_diameter".into(), json!("?"));
        assert!(holes_only(&[hole], &feats).is_none());
        let built = |volume: f64, bodies: usize| Eval { volume: Some(volume), lo: Some([0.0; 3]), hi: Some([3.0, 4.0, 0.0]), names: vec!["B".into(); bodies], ..Default::default() };
        let any_way = [Drilled { area: 10.0, along: vec![] }];
        assert!(too_much_for_holes(Some(&any_way), 1000.0, &built(1052.0, 1)));
        assert!(!too_much_for_holes(Some(&any_way), 1000.0, &built(1050.0, 1)));
        assert!(!too_much_for_holes(Some(&any_way), 1000.0, &built(1052.0, 2)));
        assert!(!too_much_for_holes(None, 1000.0, &built(9000.0, 1)));
        // on either of two planes: the longer way counts (3 or 4 mm here, not 5)
        let two_ways = [Drilled { area: 10.0, along: vec![[1.0, 0.0, 0.0], [0.0, -1.0, 0.0]] }];
        assert!(too_much_for_holes(Some(&two_ways), 1000.0, &built(1042.0, 1)));
        assert!(!too_much_for_holes(Some(&two_ways), 1000.0, &built(1040.0, 1)));
        assert!(only_takes_away(&[f("sketch"), f("cut"), f("hole"), f("revcut"), f("shell")]));
        for kind in ["boss", "fillet", "chamfer", "pattern", "mirror", "scale", "draft"] {
            assert!(!only_takes_away(&[f("cut"), f(kind)]), "{kind} may add material");
        }
        let mut unsure = f("cut");
        unsure.alt_kind = Some("boss".into());
        assert!(!only_takes_away(&[unsure]));
        assert!(cannot_grow_back(true, 100.0, 90.0));
        assert!(!cannot_grow_back(true, 100.0, 100.0));
        assert!(!cannot_grow_back(true, 100.0, 110.0));
        assert!(!cannot_grow_back(false, 100.0, 90.0));
    }

    /// The summed span is for both-ways bosses and cuts with equal decoded sides only: unequal
    /// sides a symmetric extent cannot place, and
    /// through-all / no-flag / no-sides features get nothing.
    #[test]
    fn doubled_span_is_for_equal_both_ways_extrudes() {
        let mut f = Feature { kind: "boss".into(), both_ways: true, depth_mm: Some(10.0),
                              depth_sides_mm: vec![("D1".into(), 1, 10.0), ("D2".into(), -1, 10.0)],
                              ..Default::default() };
        assert_eq!(both_ways_spans(&f), Some(20.0)); // the total distance, reached each way
        f.depth_sides_mm = vec![("D1".into(), 1, 10.0), ("D2".into(), -1, 4.0)];
        assert_eq!(both_ways_spans(&f), None);       // symmetric cannot place unequal sides
        f.depth_sides_mm = vec![];
        assert_eq!(both_ways_spans(&f), None);       // the flag without decoded sides
        f.depth_sides_mm = vec![("D1".into(), 1, 10.0), ("D2".into(), -1, 10.0)];
        f.kind = "cut".into();
        assert_eq!(both_ways_spans(&f), Some(20.0));
        f.kind = "boss".into();
        f.through_all = true;
        assert_eq!(both_ways_spans(&f), None);
        f.through_all = false;
        f.both_ways = false;
        assert_eq!(both_ways_spans(&f), None);
    }
}

/// Each planar face of the design that may be the end face a loft's profile names: a point on it
/// and its normal.
fn loft_face_points(ctx: &mut Ctx, f: &Feature, d: &Value) -> Vec<Value> {
    let Some(face) = f.section_face else { return vec![] };
    let Some(source) = ctx.feats.iter().find(|x| x.fid == face.fid).map(|x| x.name.clone()) else { return vec![] };
    let Some(id) = d["features"].as_array().and_then(|fs| fs.iter().find(|g| g["name"] == source.as_str()).and_then(|g| g["id"].as_i64())) else { return vec![] };
    ctx.body_faces(d).into_iter().filter(|x| {
        let named = x["name"].as_str().unwrap_or("");
        fillets::faces_in(&format!("{named}|{named}"), d).is_some_and(|((kind, of, which), _)| {
            // (a profile named by the faces beside it is an edge of either cap)
            kind == "end" && of == id && (face.side || matches!((face.v, which.as_str()), (0, "start" | "bottom") | (1, "top" | "end")))
        })
    }).filter(|x| !x["plane_normal"].is_null() && x["point"].is_array()).map(|x| json!({"at": x["point"], "normal": x["plane_normal"]})).collect()
}

/// How much of a flat face's area the reference solid still has on its plane, facing its way.
fn kept_of(face: &Value, theirs: &[Value]) -> f64 {
    let v = |x: &Value, k: &str| [0, 1, 2].map(|i| x[k][i].as_f64().unwrap_or(0.0));
    let (n, p) = (v(face, "plane_normal"), v(face, "point"));
    let area: f64 = theirs.iter().filter(|x| {
        let (m, q) = (v(x, "plane_normal"), v(x, "point"));
        (0..3).map(|i| m[i] * n[i]).sum::<f64>() > 0.9999 && (0..3).map(|i| (q[i] - p[i]) * n[i]).sum::<f64>().abs() < 1e-3
    }).filter_map(|x| x["area"].as_f64()).sum();
    area / face["area"].as_f64().filter(|a| *a > 0.0).unwrap_or(1.0)
}

#[cfg(test)]
mod surface_extend_pick_tests {
    use super::*;

    fn edges(shift: f64) -> Vec<Value> {
        vec![
            json!({"body":"Revolve1", "name":"F2:side:l2|F2:side:l3", "mid":[0.0,-20.25,0.0]}),
            json!({"body":"Revolve1", "name":"F2:side:l3|F2:side:l4", "mid":[5.626,-20.25,0.0]}),
            json!({"body":"Surface-Offset1", "name":"F2:side:l3~1", "mid":[0.0,-20.25,shift]}),
            json!({"body":"Surface-Offset1", "name":"F2:side:l3~2", "mid":[5.626,-20.25,shift]}),
            json!({"body":"Surface-Offset1", "name":"F2:side:l3~3", "mid":[2.813,20.25,0.0]}),
        ]
    }

    #[test]
    fn extension_picks_follow_profile_boundaries_only_when_midpoints_match() {
        let curves = vec!["l4".into(), "l2".into()];
        assert_eq!(surface_extend_points(&edges(0.0), "Revolve1", "Surface-Offset1", "l3", &curves),
            Some(vec![json!([5.626,-20.25,0.0]), json!([0.0,-20.25,0.0])]));
        assert_eq!(surface_extend_points(&edges(0.1), "Revolve1", "Surface-Offset1", "l3", &curves), None);
    }
}
