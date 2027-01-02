use super::*;

/// Python's `round(x, 6)` as a key part.
pub(super) fn k6(x: Option<f64>) -> i64 {
    (round(x.unwrap_or(0.0), 6) * 1e6).round() as i64
}

/// A solid the search has had: its volume, area and box, and where its mass sits. Two are the
/// same where those are and their centres of mass lie within what `verify::same` allows (a
/// mirrored candidate is another solid; one a hair off isn't worth a search of its own).
#[derive(Clone, Debug)]
pub(super) struct GeoKey {
    pub(super) volume: i64,
    pub(super) area: i64,
    pub(super) bounds: Vec<i64>,
    pub(super) com: Option<[f64; 3]>,
    pub(super) tol: f64,
}

impl PartialEq for GeoKey {
    fn eq(&self, o: &Self) -> bool {
        self.volume == o.volume
            && self.area == o.area
            && self.bounds == o.bounds
            && match (self.com, o.com) {
                (Some(a), Some(b)) => (0..3).all(|k| (a[k] - b[k]).abs() <= self.tol.max(o.tol)),
                (a, b) => a.is_none() && b.is_none(),
            }
    }
}

impl GeoKey {
    /// The same volume, area and box, wherever the mass sits.
    pub(super) fn same_but_mass(&self, o: &Self) -> bool {
        self.volume == o.volume && self.area == o.area && self.bounds == o.bounds
    }

    /// For the ways to place copies: a small hole put elsewhere on a large part hardly moves
    /// the centre of mass, so there only what the kernel's rounding explains is the same.
    pub(super) fn of_copies(self) -> Self {
        GeoKey { tol: self.tol * (SAME / REL), ..self }
    }
}

pub(super) fn geometry_key(r: &Eval) -> GeoKey {
    let bounds = r.lo.iter().chain(r.hi.iter()).flat_map(|a| a.iter().map(|v| k6(Some(*v)))).collect();
    let size = match (r.lo, r.hi) {
        (Some(lo), Some(hi)) => (0..3).map(|k| hi[k] - lo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0),
        _ => 1.0,
    };
    GeoKey { volume: k6(r.volume), area: k6(r.area), bounds, com: r.com, tol: REL * size }
}

/// A refusal's first sentence, whole: the import report quotes it, so only a runaway one is cut
/// (short of the report's 1024 characters).
pub(super) fn first_sentence(msg: &str) -> String {
    const MOST: usize = 700;
    let s = msg.split(". ").next().unwrap_or("");
    match s.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}…", &s[..end]),
        None => s.to_string(),
    }
}

/// The furthest the search got, and how (`partial_tree`).
pub(super) struct Best {
    pub(super) at: usize,
    pub(super) choices: Choices,
    pub(super) picks: Picks,
    pub(super) planes: HashMap<String, usize>,
    pub(super) constraints: bool,
    pub(super) dimensions_only: bool,
}

impl Ctx<'_> {
    pub(super) fn late(&mut self) -> bool {
        if self.out.gave_up.is_some() || self.hopeless.is_some() {
            return true;
        }
        let late = self.ev.now() > self.deadline.get() || self.first_over() || self.refused_over();
        self.out.timed_out |= late;
        late
    }

    /// The search got a feature further: it goes on for at least 0.3 of the budget (three times
    /// the first pass's patience), in all for at most twice the budget. A part of a hundred
    /// features that goes forward all the time isn't given up just before its end.
    pub(super) fn further(&mut self) {
        self.deep_at = self.ev.now();
        let until = (self.deep_at + 3.0 * self.patience).min(self.last_deadline);
        if until > self.deadline.get() {
            self.deadline.set(until);
        }
    }

    /// Whether the first pass has had its share of the time (see `solid`).
    pub(super) fn first_over(&self) -> bool {
        self.solid_wanted && !self.solid && self.ev.now() > self.first_until.min(self.deep_at + self.patience)
    }

    /// Whether the search is at a round SolidCraft refuses every time and has had its share.
    pub(super) fn refused_over(&self) -> bool {
        let now = self.ev.now();
        now > self.refused_until && now > self.deep_at + self.patience && self.left_out.len() < MAX_LEFT_OUT && refused_round(self).is_some()
    }

    pub(super) fn raw_design(&mut self, choices: &Choices, picks: &Picks, upto: Option<&str>) -> Value {
        // A pending design includes later sketches for dimension reporting.
        // Prefix evaluation must remain independent of their solver results.
        let end = upto.and_then(|name| self.feats.iter().position(|f| f.name == name))
            .map_or(self.feats.len(), |i| crate::thread_profiles::prefix_end(self.feats, i + 1));
        let adjusted;
        let picks = if self.dimensions_only {
            adjusted = picks.with("dimensions_only", json!(true));
            &adjusted
        } else { picks };
        let mut d = design(&self.name, &mut self.feats[..end], choices, &self.planes, self.constraints, picks, upto);
        fillets::name_bodies(&mut d);
        d
    }

    pub(super) fn design(&mut self, choices: &Choices, picks: &Picks, upto: Option<&str>) -> Value {
        let mut d = self.raw_design(choices, picks, upto);
        if let Some(o) = d.as_object_mut() {
            o.remove("pending");
        }
        d
    }

    pub(super) fn prefix(&mut self, choices: &Choices, picks: &Picks, upto: &str) -> (Value, Option<Eval>) {
        // (past its time the search writes no design either: a large part's takes as long as a
        // build, and the loops still running come here once for each way they have left)
        if self.out.gave_up.is_some() || self.hopeless.is_some() || self.first_over() || self.refused_over() || self.ev.out_of_time() {
            return (Value::Null, None);
        }
        let d = self.design(choices, picks, Some(upto));
        let r = self.ev.evaluate(&d);
        if let Some(e) = &r {
            let f = self.fails.entry(upto.to_string()).or_default();
            match e.errors.first() {
                Some(msg) => *f.0.entry(first_sentence(msg)).or_default() += 1,
                None => f.1 += 1,
            }
            let tally = self.unsupported.entry(upto.to_string()).or_insert((0, 0));
            if e.errors.is_empty() {
                tally.1 += 1;
            } else if let Some(msg) = e.errors.iter().find(|m| {
                // (a cut refused as sheet metal only: not before it was tried on a solid copy)
                m.contains("not supported yet")
                    && !m.contains("larger than the faces")
                    && (refused_on_sheet(m).is_none() || picks.get(&format!("solid:{upto}")).is_some_and(|v| !v.is_null()))
            }) {
                // a fillet too large for the faces its edges were picked on may fit other edges,
                // or the same edges once an earlier round takes fewer: not a feature SolidCraft
                // can't build
                tally.0 += 1;
                if tally.0 >= UNSUPPORTED_LIMIT && tally.1 == 0 {
                    self.out.gave_up = Some(format!("{upto}: {msg}"));
                }
            }
        }
        if std::env::var_os("SW2SC_TRACE").is_some() {
            // for following the search on one part: each partial build, its volume and box or
            // why it didn't build (`SW2SC_TRACE=1`, on stderr)
            // (with the way it was made: its direction and operation, start, span and end)
            let mut way = choices.get(upto).map(|c| c.to_string()).unwrap_or_default();
            for k in ["start", "span", "to", "drop", "flipside", "draftout"] {
                if let Some(v) = picks.get(&format!("{k}:{upto}")) {
                    way.push_str(&format!(" {k} {v}"));
                }
            }
            // (with `SW2SC_TRACE_DESIGNS=FOLDER`, each build that works is kept too, to compare
            // its faces with the part's)
            if let (Some(dir), Some(v)) = (std::env::var_os("SW2SC_TRACE_DESIGNS"), r.as_ref().filter(|e| e.errors.is_empty()).and_then(|e| e.volume)) {
                let kept = d.to_string();
                let mut h = std::collections::hash_map::DefaultHasher::new();
                std::hash::Hash::hash(&kept, &mut h);
                let file = format!("{upto}-{v:.1}-{:08x}.solidcraft", std::hash::Hasher::finish(&h) as u32);
                let _ = std::fs::write(std::path::Path::new(&dir).join(file), kept);
            }
            let upto = format!("{upto} {way}");
            match &r {
                Some(e) if e.errors.is_empty() => eprintln!("trace: {upto}: volume {:?} box {:?}..{:?} com {:?}", e.volume, e.lo, e.hi, e.com),
                Some(e) => eprintln!("trace: {upto}: {}", e.errors.join("; ")),
                None => eprintln!("trace: {upto}: not evaluated"),
            }
        }
        (d, r)
    }

    /// `fillets::body_faces` (its faces from `Timed`'s cache).
    pub(super) fn body_faces(&mut self, d: &Value) -> Vec<Value> {
        fillets::body_faces(d, self.ev)
    }

    /// Evaluate a candidate, remember how close it came, and say whether it matches.
    pub(super) fn judge(&mut self, d: &Value) -> bool {
        // (the design as it is delivered has the same solid, and is the one compared below: it is
        // measured at once where the search's own form of it wasn't built already)
        let placed = self.placing.map(|placing| placing(d, self.feats));
        let r = self.ev.evaluate(placed.as_ref().filter(|_| !self.ev.has_evaluated(d)).unwrap_or(d));
        self.out.tries += 1;
        // `SW2SC_TRACE_DESIGNS=FOLDER`: every whole design the search made, by number
        if let Some(dir) = std::env::var_os("SW2SC_TRACE_DESIGNS") {
            let to = std::path::Path::new(&dir).join(format!("{}.solidcraft", self.out.tries));
            let _ = std::fs::write(to, d.to_string());
            eprintln!("trace: whole design {}: volume {:?} area {:?} com {:?} errors {:?}", self.out.tries, r.as_ref().and_then(|e| e.volume),
                r.as_ref().and_then(|e| e.area), r.as_ref().and_then(|e| e.com), r.as_ref().and_then(|e| e.errors.first()));
        }
        if let (Some(r), Some(rf)) = (&r, &self.rf) {
            if self.out.closest.as_ref().is_none_or(|c| gap(r, rf) < gap(c, rf)) {
                self.out.closest = Some(r.clone());
                self.out.closest_design = Some(d.clone());
            }
        }
        if !self.left_out.is_empty() {
            let whole = placed.unwrap_or_else(|| d.clone());
            let Some(other) = self.only_rounds_differ(d, &whole) else { return false };
            self.out.checked = Some(match (&other, self.placing) {
                (Some(d), Some(placing)) => placing(d, self.feats),
                (Some(d), None) => d.clone(),
                _ => whole,
            });
            self.instead = other;
            self.out.left_out = self.left_out.clone();
            return true;
        }
        let rel = |of: &Value, d: &Value| if crate::verify::close_rounds_allowed(d) { shape_rel(of, d).max(crate::verify::CLOSE_REL) } else { shape_rel(of, d) };
        if !same(r.as_ref(), self.rf.as_ref()) || !same_volume_within(r.as_ref(), self.rf.as_ref(), rel(&self.reference, d)) {
            return self.turned_back(d, r.as_ref());
        }
        // A short cut or boss buried in the part takes the same volume either way from its sketch
        // and moves the mass by less than `same` tells apart. Where the mass is not quite the
        // part's, turning one round may put it there: far cheaper than comparing the two solids.
        if let Some(better) = self.mass_placed(d, r.as_ref()) {
            if self.judge(&better) {
                self.instead.get_or_insert(better);
                return true;
            }
        }
        if self.refused.contains(&d.to_string()) {
            return false;
        }
        // Totals and centres can agree for different solids. Require a geometric check after
        // the metric filter, including for multiple bodies and when booleans are unavailable.
        // The host can provide an inspection-only check through shape_matches.
        let reference = self.reference.clone();
        // (the design as it is delivered is the one compared: that takes as long as building a
        // large part four times, and is not done again for the same design)
        let Some(placed) = placed else {
            if self.ev.shape_matches(&reference, d) || self.only_rounds_differ(d, d).is_some() {
                return true;
            }
            self.out.close_round = crate::verify::close_round(&mut *self.ev, &reference, d);
            if self.out.close_round.is_none() {
                self.refused.insert(d.to_string());
            }
            return self.out.close_round.is_some();
        };
        let r = self.ev.evaluate(&placed);
        if !same(r.as_ref(), self.rf.as_ref()) || !same_volume_within(r.as_ref(), self.rf.as_ref(), rel(&self.reference, &placed)) {
            return false;
        }
        if !self.ev.shape_matches(&reference, &placed) && self.only_rounds_differ(d, &placed).is_none() {
            self.out.close_round = crate::verify::close_round(&mut *self.ev, &reference, &placed);
            if self.out.close_round.is_none() {
                self.refused.insert(d.to_string());
                return false;
            }
        }
        self.out.checked = Some(placed);
        true
    }

    /// `d` (measured as `r`) with one blind extrusion reversed, where that puts its centre of
    /// mass far nearer the part's with volume, area and box still the part's.
    pub(super) fn mass_placed(&mut self, d: &Value, r: Option<&Eval>) -> Option<Value> {
        let (r, rf) = (r?, self.rf.clone()?);
        // (measured alike, two equal solids have centres within millionths of a millimetre)
        let off = com_apart(r, &rf).filter(|off| *off > 2e-5 && self.flips > 0)?;
        self.flips -= 1;
        for t in one_way_reversed(d) {
            if self.late() {
                return None;
            }
            let Some(e) = self.ev.evaluate(&t) else { continue };
            if same(Some(&e), Some(&rf)) && com_apart(&e, &rf).is_some_and(|near| near < 0.1 * off) {
                return Some(t);
            }
        }
        None
    }

    /// A design with the part's volume, area and box whose mass sits elsewhere has a feature at
    /// the other end: a sketch read half a turn round in its plane. Each sketch of `d` is turned
    /// in turn, alone and with one extrusion's direction reversed, and the design taken that is
    /// the part (`instead`). Only for the first such design: the turns cost an evaluation each.
    pub(super) fn turned_back(&mut self, d: &Value, r: Option<&Eval>) -> bool {
        let (Some(r), Some(rf)) = (r, self.rf.clone()) else { return false };
        if self.turning || self.turns == 0 || !r.errors.is_empty() || !elsewhere(r, &rf) {
            return false;
        }
        self.turns -= 1;
        self.turning = true;
        let found = turns_of(d).into_iter().any(|t| {
            if self.late() {
                return false;
            }
            let r = self.ev.evaluate(&t);
            if !same(r.as_ref(), Some(&rf)) || !self.judge(&t) {
                return false;
            }
            self.instead.get_or_insert(t);
            true
        });
        self.turning = false;
        found
    }

    /// Whether the design `d` (`placed` as it is delivered) is the part's own solid but for the
    /// rounds it leaves out, `left_out::explains`; a round made a hair smaller is made smaller still
    /// for that, as SolidCraft can't cut solids from each other that lie so close. Where one of the
    /// other edge sets a round left out may be on fits instead, the design with it is given.
    pub(super) fn only_rounds_differ(&mut self, d: &Value, placed: &Value) -> Option<Option<Value>> {
        use crate::left_out::{compare_less, explains, most, Round, EASE_MM};
        use crate::verify::SHAPE_REL;
        let r = self.ev.evaluate(placed)?;
        let volume = self.rf.as_ref()?.volume?;
        if !r.errors.is_empty() || r.volume.is_none_or(|v| v <= 0.0) {
            return None;
        }
        let hair = format!(" - {EASE_MM}");
        let mut probe = placed.clone();
        let mut fixed: Vec<Round> = Vec::new();
        // (one left out: where it is, and each edge set it may be on)
        let mut open: Vec<(usize, f64, Vec<(Value, Vec<Value>)>)> = Vec::new();
        for (at, g) in d["features"].as_array()?.iter().enumerate() {
            let name = g["name"].as_str().unwrap_or("");
            let eased = g["radius"].as_str().and_then(|x| x.strip_suffix(&hair)).filter(|_| g["suppressed"] == false);
            let gone = g["suppressed"] == true && self.left_out.iter().any(|x| x.0 == name);
            if eased.is_none() && !gone {
                continue;
            }
            let size = self.by_fname(name).and_then(round_size)?;
            let mut before = d.clone();
            before["features"].as_array_mut()?.truncate(at);
            let all = self.ev.edges(&before)?;
            let picked = |names: &Value| -> Option<Vec<Value>> {
                let names = names.as_array()?;
                let found: Vec<Value> = all.as_array()?.iter().filter(|e| names.contains(&e["name"])).cloned().collect();
                (!found.is_empty() && found.len() >= names.len()).then_some(found)
            };
            if let Some(full) = eased {
                let less = compare_less(size);
                let same = probe["features"].as_array_mut()?.iter_mut().find(|p| p["name"] == name && p["radius"] == g["radius"])?;
                same["radius"] = json!(format!("{full} - {less}"));
                fixed.push(Round::smaller(picked(&g["edge_names"])?, size, less));
            } else {
                let mut sets: Vec<Value> = vec![json!({"edges": g["edges"], "edge_names": g["edge_names"]})];
                sets.extend(self.left_out_sets.get(name).into_iter().flatten().filter(|s| s["edge_names"] != g["edge_names"]).cloned());
                open.push((at, size, sets.into_iter().filter_map(|s| { let e = picked(&s["edge_names"])?; Some((s, e)) }).collect()));
            }
        }
        if open.len() != self.left_out.len() || fixed.is_empty() && open.is_empty() {
            return None;
        }
        // volumes further apart than any such round makes: not worth cutting the solids from each
        // other, which can take SolidCraft minutes
        let own = |sets: &[(Value, Vec<Value>)], size: f64| sets.iter().filter_map(|s| most(&[Round::whole(s.1.clone(), size)])).fold(0.0, f64::max);
        let allowed = most(&fixed)? + open.iter().map(|o| own(&o.2, o.1)).sum::<f64>() + SHAPE_REL * volume.max(1.0);
        let apart = (r.volume? - volume).abs();
        if std::env::var_os("SW2SC_TRACE").is_some() {
            eprintln!("trace: without {:?}: {apart:.4} mm3 from the part, {allowed:.4} allowed", self.left_out.iter().map(|x| &x.0).collect::<Vec<_>>());
        }
        if apart > allowed {
            return None;
        }
        let reference = self.reference.clone();
        let mut pieces = self.ev.difference_pieces(&probe, &reference)?;
        pieces.extend(self.ev.difference_pieces(&reference, &probe)?);
        let ways: usize = open.iter().map(|o| o.2.len()).product();
        for way in 0..ways.min(64) {
            let mut n = way;
            let mut rounds: Vec<Round> = fixed.iter().map(|r| Round { edges: r.edges.clone(), ..*r }).collect();
            let mut out = d.clone();
            for (at, size, sets) in &open {
                let (set, edges) = &sets[n % sets.len()];
                n /= sets.len();
                rounds.push(Round::whole(edges.clone(), *size));
                for k in ["edges", "edge_names"] {
                    out["features"][at][k] = set[k].clone();
                }
            }
            if explains(&pieces, &rounds, volume) {
                return Some((way > 0).then_some(out));
            }
        }
        if std::env::var_os("SW2SC_TRACE").is_some() {
            eprintln!("trace: without {:?}: {} pieces differ, {:.4} mm3, not at its edges alone", self.left_out.iter().map(|x| &x.0).collect::<Vec<_>>(), pieces.len(), pieces.iter().map(|p| p.0).sum::<f64>());
        }
        None
    }

    pub(super) fn by_fname(&self, n: &str) -> Option<&Feature> {
        self.feats.iter().find(|x| x.name == n)
    }
}
