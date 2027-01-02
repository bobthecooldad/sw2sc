use super::*;

/// An assembly's mates as joints between its own placements, by their names.
#[derive(Default)]
pub(super) struct Joints {
    pub(super) joints: Vec<Value>,
    pub(super) params: Vec<Value>,
    /// The placements joints let move.
    pub(super) loose: HashSet<String>,
    pub(super) left_out: Vec<(String, String)>,
}

pub(super) fn joints_of(source: &Path, name: &str, cli: &Path, part: &dyn Fn(&str) -> Option<PathBuf>) -> Joints {
    let mut out = Joints::default();
    let Ok(sw) = SwFile::open(source) else { return out };
    if crate::mates::read(&sw).is_empty() {
        return out;
    }
    let Ok((mut design, _)) = convert_assembly(&sw, name, &mut |_| None) else { return out };
    // (a stand-in for each part's solid: what the check puts its cubes on)
    let mut next = design["next_id"].as_i64().unwrap_or(1);
    let mut feats = Vec::new();
    for c in design["components"].as_array().into_iter().flatten() {
        if c["metadata"][METADATA_KEY]["document_type"] != "ASSEMBLY" {
            feats.push(json!({"id": next, "name": c["name"], "suppressed": false, "component": c["id"], "type": "import"}));
            next += 1;
        }
    }
    design["features"] = json!(feats);
    design["next_id"] = json!(next);
    let mut ev = CliEvaluator::new(cli);
    let (_, left_out) = add_joints_on_frames(&sw, &mut design, &mut ev, &mut |f| SwFile::open(&part(f)?).ok());
    out.left_out = left_out;
    let names: HashMap<i64, String> = design["occurrences"].as_array().into_iter().flatten().filter(|o| o["parent"] == 0).filter_map(|o| Some((o["id"].as_i64()?, o["name"].as_str()?.to_string()))).collect();
    out.loose = design["occurrences"].as_array().into_iter().flatten().filter(|o| o["parent"] == 0 && o["grounded"] == false).filter_map(|o| o["name"].as_str().map(String::from)).collect();
    out.params = design["params"].as_array().cloned().unwrap_or_default();
    for mut j in design["assembly"]["joints"].as_array().cloned().unwrap_or_default() {
        for s in ["a", "b"] {
            let id = j[s]["occurrence"].as_i64().unwrap_or(0);
            j[s]["occurrence"] = if id == 0 { json!(0) } else { json!(names.get(&id)) };
        }
        out.joints.push(j);
    }
    out
}

/// Which of the placements SolidCraft has is each of the plan's: one of the same part at the
/// same place, each taken once. (Not by its name: inside a subassembly SolidCraft numbers the
/// placements anew.) `found`: each placement's component's name and transform; `wanted`: the
/// same of the plan's.
pub(super) fn matched(wanted: &[(&str, &Value)], found: &[(&str, &Value)]) -> Vec<Option<usize>> {
    let mut free: Vec<bool> = vec![true; found.len()];
    // (a component whose name was taken already has a number after it: `shim (2)`)
    let named = |have: &str, want: &str| have == want || have.strip_prefix(want).is_some_and(|r| r.starts_with(" (") && r.ends_with(')'));
    wanted
        .iter()
        .map(|(name, at)| {
            let i = (0..found.len()).find(|&i| free[i] && named(found[i].0, name) && apart(found[i].1, at) < PLACE_TOL)?;
            free[i] = false;
            Some(i)
        })
        .collect()
}

pub(super) struct Writer<'a> {
    pub(super) plan: &'a Plan,
    pub(super) folder: &'a Path,
    pub(super) runner: &'a Runner,
    pub(super) parts: &'a [PartDone],
    pub(super) options: &'a Options,
}

/// An assembly file as written.
#[derive(Default)]
pub(super) struct AssemblyDone {
    pub(super) written: bool,
    pub(super) joints: usize,
    pub(super) patterns: usize,
    pub(super) patterns_taken: usize,
    pub(super) notes: Vec<Note>,
}

/// What an assembly's component patterns add to its saved file.
pub(super) struct Patterns {
    pub(super) names: Vec<String>,
    pub(super) features: Vec<Value>,
    pub(super) params: Vec<Value>,
    /// The placements the patterns make.
    pub(super) made: HashSet<i64>,
    pub(super) next_id: i64,
}

impl Writer<'_> {
    /// What SolidCraft calls the component it links the target's file as: the file's name.
    pub(super) fn name(&self, t: Target) -> &str {
        let out = self.out(t);
        out.rsplit_once('.').map_or(out, |(name, _)| name)
    }

    pub(super) fn out(&self, t: Target) -> &str {
        match t {
            Target::Part(i) => &self.plan.parts[i].out,
            Target::Assembly(i) => &self.plan.assemblies[i].doc.out,
        }
    }

    /// The children an assembly file links: those with a file and something in it.
    pub(super) fn placed<'b>(&self, a: &'b Assembly, full: &[bool]) -> Vec<&'b Child> {
        a.children.iter().filter(|c| match c.target { Target::Part(i) => self.parts[i].bodies > 0, Target::Assembly(i) => full[i] }).collect()
    }

    /// The file of a part placed in the assembly, by the path SolidWorks saved. None where
    /// parts of that name come from different files.
    pub(super) fn source_of(&self, a: &Assembly, saved: &str) -> Option<PathBuf> {
        let wanted = basename(saved).to_lowercase();
        let mut found: Vec<&PathBuf> = a.children.iter()
            .filter_map(|c| match c.target { Target::Part(i) if self.parts[i].local.is_none() => Some(&self.plan.parts[i]), _ => None })
            .filter(|d| basename(&d.file).to_lowercase() == wanted)
            .filter_map(|d| d.source.as_ref())
            .collect();
        found.sort();
        found.dedup();
        if let [one] = found.as_slice() { Some(one.to_path_buf()) } else { None }
    }

    pub(super) fn write(&self, index: usize, full: &[bool]) -> AssemblyDone {
        let a = &self.plan.assemblies[index];
        let mut done = AssemblyDone::default();
        let children = self.placed(a, full);
        if children.is_empty() {
            done.notes.push(note("Assembly left out", &a.doc.name, "nothing placed in it has geometry"));
            return done;
        }
        let path = self.folder.join(&a.doc.out);
        let mut seen = HashSet::new();
        let mut steps: Vec<Value> = children
            .iter()
            .map(|c| {
                let mut p = json!({"path": self.folder.join(self.out(c.target)), "matrix": row_major(&c.transform), "tolerance": 1e-6});
                if matches!(c.target, Target::Assembly(_)) {
                    p["structure"] = json!(true);
                }
                if !seen.insert(c.target) {
                    p["reuse"] = json!(true);
                }
                json!({"command": "component.insert_design", "params": p})
            })
            .collect();
        steps.push(json!({"command": "file.save_as", "params": {"path": path, "linked_bodies": false, "overwrite": true}}));
        let replies = match self.runner.run(None, &steps) {
            Ok(r) => r,
            Err(why) => {
                done.notes.push(note("Assembly not written", &a.doc.name, why));
                return done;
            }
        };
        let ids: Vec<i64> = replies.iter().take(children.len()).map(|r| r["occurrence"].as_i64().unwrap_or(0)).collect();
        let joints = match &a.doc.source {
            Some(s) if self.options.joints => joints_of(s, &a.doc.name, &self.runner.cli, &|f| self.source_of(a, f)),
            _ => Joints::default(),
        };
        for (m, why) in &joints.left_out {
            done.notes.push(note("Mate left out", &format!("{m} in {}", a.doc.name), why.clone()));
        }
        let Ok(saved) = std::fs::read(&path) else {
            done.notes.push(note("Assembly not written", &a.doc.name, "the saved file couldn't be read back"));
            return done;
        };
        let patterns = self.patterns_of(a, &saved, &children, &ids, &mut done);
        // patterns and joints only where every part stays: SolidCraft applies both as it opens
        // the file. Each try starts from the file as saved, without what the last one added
        let mut tries = vec![(true, true), (false, true), (true, false), (false, false)];
        tries.retain(|&(j, p)| (!j || !joints.joints.is_empty()) && (!p || patterns.is_some()));
        for (with_joints, with_patterns) in tries {
            let j = with_joints.then_some(&joints);
            let p = patterns.as_ref().filter(|_| with_patterns);
            let n = match self.finish(a, &path, &saved, &children, &ids, full, j, p) {
                Ok(n) => n,
                Err(why) => {
                    done.notes.push(note("Assembly not written", &a.doc.name, why));
                    return done;
                }
            };
            if (with_joints || with_patterns) && !self.stays(&path, &children, &ids) {
                continue;
            }
            done.joints = n;
            done.patterns_taken = p.map_or(0, |p| p.names.len());
            if !with_joints && !joints.joints.is_empty() {
                done.notes.push(note("Joints left out", &a.doc.name, format!("with its {} joints a part moves from where SolidWorks placed it", joints.joints.len())));
            }
            if let (false, Some(p)) = (with_patterns, &patterns) {
                done.notes.push(note("Component patterns kept as placements", &format!("{} in {}", p.names.join(", "), a.doc.name), "with them SolidCraft moves a part from where SolidWorks placed it"));
            }
            break;
        }
        done.written = true;
        done
    }

    /// The assembly's own component patterns over its placements, as the plugin's single-design
    /// import takes them; counts and explains them in `done`.
    pub(super) fn patterns_of(&self, a: &Assembly, saved: &[u8], children: &[&Child], ids: &[i64], done: &mut AssemblyDone) -> Option<Patterns> {
        let sw = SwFile::open(a.doc.source.as_ref()?).ok()?;
        done.patterns = local_patterns(&sw).len();
        if done.patterns == 0 {
            return None;
        }
        let file = Container::read(saved)?;
        let occs = file.design["occurrences"].as_array()?;
        let component = |id: i64| occs.iter().find(|o| o["id"].as_i64() == Some(id)).and_then(|o| o["component"].as_i64());
        let next = file.design["next_id"].as_i64()?;
        // the placements alone, under the ids they have in the file: the patterns are found and
        // checked on these, each component standing in as a few small cubes
        let (mut comps, mut places) = (Vec::new(), Vec::new());
        for (c, &id) in children.iter().zip(ids) {
            let cid = component(id)?;
            if !comps.contains(&cid) {
                comps.push(cid);
            }
            places.push(json!({"id": id, "component": cid, "parent": 0, "name": c.name, "transform": c.transform, "grounded": true}));
        }
        let mut design = json!({
            "format": file.design["format"], "name": a.doc.name, "units": "mm", "params": [],
            "components": comps.iter().map(|c| json!({"id": c, "name": format!("part {c}"), "parent": 0})).collect::<Vec<_>>(),
            "occurrences": places,
            "features": comps.iter().map(|c| json!({"component": c})).collect::<Vec<_>>(),
            "next_id": next,
        });
        let (names, left) = add_patterns(&sw, &mut design, &mut CliEvaluator::new(&self.runner.cli));
        for (p, why) in &left {
            done.notes.push(note("Component pattern kept as placements", &format!("{p} in {}", a.doc.name), why.clone()));
        }
        for p in local_patterns(&sw).iter().filter(|p| !names.contains(p) && !left.iter().any(|l| &l.0 == *p)) {
            done.notes.push(note("Component pattern kept as placements", &format!("{p} in {}", a.doc.name), "not a linear or circular pattern with a count and spacing that can be read"));
        }
        if names.is_empty() {
            return None;
        }
        let features: Vec<Value> = design["features"].as_array()?.iter().filter(|f| f["type"] == "pattern").cloned().collect();
        let made = features.iter().flat_map(|f| f["occurrences"].as_array().into_iter().flatten().filter_map(Value::as_i64)).collect();
        Some(Patterns { names, features, params: design["params"].as_array()?.clone(), made, next_id: design["next_id"].as_i64()? })
    }

    /// Whether the saved file opens with each of its placements where it belongs.
    pub(super) fn stays(&self, path: &Path, children: &[&Child], ids: &[i64]) -> bool {
        let Ok(r) = self.runner.run(Some(path), &[json!({"command": "component.list", "params": {}})]) else { return false };
        let top: HashMap<i64, &Value> = r[0]["components"][0]["children"].as_array().into_iter().flatten().filter_map(|o| Some((o["id"].as_i64()?, &o["transform"]))).collect();
        children.iter().zip(ids).all(|(c, id)| top.get(id).is_some_and(|t| apart(t, &c.transform) < PLACE_TOL))
    }

    /// Writes into the saved file what its commands don't: the placements' names, which are
    /// held, what is hidden, the assembly's properties and its joints. Returns how many joints.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish(&self, a: &Assembly, path: &Path, saved: &[u8], children: &[&Child], ids: &[i64], full: &[bool], joints: Option<&Joints>, patterns: Option<&Patterns>) -> Result<usize, String> {
        let mut file = Container::read(saved).ok_or("the saved file couldn't be read back")?;
        let d = &mut file.design;
        let mut names: HashMap<i64, String> = ids.iter().copied().zip(children.iter().map(|c| c.name.clone())).collect();
        let id_of: HashMap<&str, i64> = children.iter().map(|c| c.name.as_str()).zip(ids.iter().copied()).collect();
        let mut hidden = Vec::new();
        self.below(d, 0, a, ids, full, &mut vec![], &mut names, &mut hidden);
        for o in d["occurrences"].as_array_mut().into_iter().flatten() {
            let Some(name) = o["id"].as_i64().and_then(|id| names.get(&id)) else { continue };
            if o["parent"].as_i64().unwrap_or(0) == 0 {
                o["grounded"] = json!(!joints.is_some_and(|j| j.loose.contains(name)));
            }
            o["name"] = json!(name);
        }
        if hidden.is_empty() {
            d["visibility"].as_object_mut().map(|v| v.remove("hidden_occurrences"));
        } else {
            d["visibility"]["hidden_occurrences"] = json!(hidden);
        }
        if d["visibility"].is_null() || d["visibility"].as_object().is_some_and(|v| v.is_empty()) {
            d.as_object_mut().map(|d| d.remove("visibility"));
        }
        self.properties(a, d);
        if let Some(p) = patterns {
            // (what a pattern makes is held by the pattern, not where it was put)
            for o in d["occurrences"].as_array_mut().into_iter().flatten() {
                if o["id"].as_i64().is_some_and(|id| p.made.contains(&id)) {
                    o["grounded"] = json!(false);
                }
            }
            for (key, more) in [("features", &p.features), ("params", &p.params)] {
                let mut list = d[key].as_array().cloned().unwrap_or_default();
                list.extend(more.iter().cloned());
                d[key] = json!(list);
            }
            d["next_id"] = json!(p.next_id.max(d["next_id"].as_i64().unwrap_or(1)));
        }
        let mut count = 0;
        if let Some(j) = joints {
            let mut next = d["next_id"].as_i64().unwrap_or(1);
            let mut list = Vec::new();
            for mut one in j.joints.iter().cloned() {
                let sides: Option<Vec<i64>> = ["a", "b"].iter().map(|s| match &one[*s]["occurrence"] { Value::String(n) => id_of.get(n.as_str()).copied(), v => v.as_i64() }).collect();
                let Some(sides) = sides else { continue };
                one["a"]["occurrence"] = json!(sides[0]);
                one["b"]["occurrence"] = json!(sides[1]);
                one["id"] = json!(next);
                // (where the parts are now is where the file opens: without these a joint opens
                // at nought, and swings its part)
                one["base_values"] = one["values"].clone();
                one["captured"] = one["values"].clone();
                next += 1;
                list.push(one);
            }
            count = list.len();
            d["next_id"] = json!(next);
            d["assembly"] = json!({"joints": list, "rigid_groups": d["assembly"]["rigid_groups"].as_array().cloned().unwrap_or_default()});
            let mut params = d["params"].as_array().cloned().unwrap_or_default();
            params.extend(j.params.iter().cloned());
            d["params"] = json!(params);
        }
        std::fs::write(path, file.write()).map_err(|e| e.to_string())?;
        Ok(count)
    }

    /// The names SolidWorks gives the placements below `component`, which holds `a`'s children,
    /// and the whole path of each hidden one. `ids`: their occurrences, where known.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn below(&self, d: &Value, component: i64, a: &Assembly, ids: &[i64], full: &[bool], at: &mut Vec<i64>, names: &mut HashMap<i64, String>, hidden: &mut Vec<Vec<i64>>) {
        let children = self.placed(a, full);
        let inside: Vec<&Value> = d["occurrences"].as_array().into_iter().flatten().filter(|o| o["parent"].as_i64().unwrap_or(0) == component).collect();
        let found: Vec<Option<&Value>> = if ids.is_empty() {
            let title: HashMap<i64, &str> = d["components"].as_array().into_iter().flatten().filter_map(|c| Some((c["id"].as_i64()?, c["name"].as_str()?))).collect();
            let have: Vec<(&str, &Value)> = inside.iter().map(|o| (o["component"].as_i64().and_then(|c| title.get(&c)).copied().unwrap_or(""), &o["transform"])).collect();
            let want: Vec<(&str, &Value)> = children.iter().map(|c| (self.name(c.target), &c.transform)).collect();
            matched(&want, &have).into_iter().map(|m| m.map(|i| inside[i])).collect()
        } else {
            ids.iter().map(|id| inside.iter().find(|o| o["id"].as_i64() == Some(*id)).copied()).collect()
        };
        for (c, o) in children.into_iter().zip(found) {
            let Some((o, id)) = o.and_then(|o| Some((o, o["id"].as_i64()?))) else { continue };
            names.insert(id, c.name.clone());
            at.push(id);
            if c.hidden {
                hidden.push(at.clone());
            }
            if let Target::Assembly(i) = c.target {
                self.below(d, o["component"].as_i64().unwrap_or(-1), &self.plan.assemblies[i], &[], full, at, names, hidden);
            }
            at.pop();
        }
    }

    /// The assembly's part number, description, and the colours placed in it as its finish.
    pub(super) fn properties(&self, a: &Assembly, d: &mut Value) {
        let mut meta = json!({METADATA_KEY: {"converter": format!("sw2sc {} (linked files)", VERSION.trim()), "file": a.doc.file, "configuration": a.doc.configuration, "document_type": "ASSEMBLY"}});
        if let Some(sw) = a.doc.source.as_ref().and_then(|s| SwFile::open(s).ok()) {
            let mut one = json!({"components": [{"id": 1, "metadata": {METADATA_KEY: {}}}], "metadata": {}});
            crate::props::apply(&sw, &mut one, &[], METADATA_KEY);
            for (k, v) in one["metadata"].as_object().into_iter().flatten() {
                meta[k] = v.clone();
            }
            if one["components"][0]["properties"].is_object() {
                meta[METADATA_KEY]["properties"] = one["components"][0]["properties"].take();
            }
        }
        let mut colours: Vec<&str> = a.children.iter().filter_map(|c| match c.target { Target::Part(i) => self.parts[i].colour.as_deref(), _ => None }).collect();
        colours.sort();
        colours.dedup();
        if !colours.is_empty() {
            meta["finish"] = json!(colours.join(", "));
        }
        d["metadata"] = meta;
        d["name"] = json!(a.doc.name);
    }

    /// Compares the top assembly as SolidCraft opens it with the plan: every part's placement,
    /// at every depth, and its bodies.
    pub(super) fn compare(&self, list: &Value, full: &[bool], out: &mut Outcome) {
        let comps: HashMap<i64, &Value> = list["components"].as_array().into_iter().flatten().filter_map(|c| Some((c["id"].as_i64()?, c))).collect();
        let top = self.plan.assemblies.len() - 1;
        self.compare_in(&comps, 0, top, "", full, out);
    }

    pub(super) fn compare_in(&self, comps: &HashMap<i64, &Value>, component: i64, assembly: usize, at: &str, full: &[bool], out: &mut Outcome) {
        let a = &self.plan.assemblies[assembly];
        let inside: Vec<&Value> = comps.get(&component).and_then(|c| c["children"].as_array()).into_iter().flatten().collect();
        let children = self.placed(a, full);
        let part_of = |o: &Value| o["component"].as_i64().and_then(|c| comps.get(&c)).copied();
        let have: Vec<(&str, &Value)> = inside.iter().map(|o| (part_of(o).and_then(|c| c["name"].as_str()).unwrap_or(""), &o["transform"])).collect();
        let want: Vec<(&str, &Value)> = children.iter().map(|c| (self.name(c.target), &c.transform)).collect();
        let at_place: Vec<Option<&Value>> = matched(&want, &have).into_iter().map(|m| m.map(|i| inside[i])).collect();
        // (SolidWorks places these too: they stay in the count, as not matching)
        out.placements += a.unplaced;
        let mut linked = children.iter().zip(at_place).peekable();
        // (every child SolidWorks places, linked or not: one left out must not leave the count)
        for c in &a.children {
            let linked = linked.next_if(|l| std::ptr::eq(*l.0, c));
            let found = linked.and_then(|l| l.1);
            let path = format!("{at}{}", c.name);
            let mut say = |why: String| out.notes.push(note("Not as SolidWorks has it", &path, why));
            match c.target {
                Target::Part(i) => {
                    let part = &self.parts[i];
                    // (a part that only names a colour has no solid in SolidWorks either)
                    if part.bodies == 0 && part.colour.is_some() {
                        continue;
                    }
                    let bodies = found.and_then(part_of).and_then(|c| c["bodies"].as_array()).map_or(0, Vec::len);
                    if part.bodies == 0 {
                        say("left out: it has no body".into());
                    } else if found.is_none() {
                        say("not at its place".into());
                    } else if bodies != part.bodies {
                        say(format!("{bodies} of its {} bodies", part.bodies));
                    } else if part.unsure {
                        say("its solid may not be the one SolidWorks shows".into());
                    } else {
                        out.matching += 1;
                    }
                    out.placements += 1;
                }
                Target::Assembly(i) => {
                    if found.is_none() {
                        say(if linked.is_some() { "not at its place" } else { "left out" }.into());
                    }
                    self.compare_in(comps, found.and_then(|o| o["component"].as_i64()).unwrap_or(-1), i, &format!("{path}/"), full, out);
                }
            }
        }
    }
}
