use super::*;

pub(super) const MAX_DEPTH: usize = 32;
pub(super) const MAX_OCCURRENCES: usize = 100_000;
/// How many evaluations the search for joints that would move parts may take.
pub(super) const MAX_CHECKS: usize = 60;
/// The same on the stand-in of small cubes, where a check is quick.
pub(super) const MAX_PROXY_CHECKS: usize = 600;
/// How much of the parts' solids (STEP text) one design may carry: a plugin hands over at most
/// 256 MiB, and the rest of the design and the joints take some room too.
pub(super) const STEP_BUDGET: usize = 236 << 20;

/// The largest design SolidCraft's `evaluate` stages (256 MiB), with room to spare.
pub const EVAL_LIMIT: usize = 240 << 20;

/// Whether the design is too large to be evaluated whole: its parts' solids (STEP text) alone
/// come near the limit.
pub(super) fn too_large(design: &Value) -> bool {
    step_bytes(design["features"].as_array().map_or(&[], |v| v.as_slice()), None) + (8 << 20) > EVAL_LIMIT
}

/// The STEP text of the features (of one component's, where given).
pub(super) fn step_bytes(feats: &[Value], component: Option<i64>) -> usize {
    feats.iter().filter(|f| component.is_none_or(|c| f["component"] == c)).filter_map(|f| f["step"].as_str()).map(str::len).sum()
}

/// About how long (seconds) a rebuild of solids from this much STEP takes: reading the STEP is
/// most of it (84 MB in 137 s, with or without SMLib's check).
pub(super) fn rebuild_seconds(step: usize) -> f64 {
    step as f64 / 1e6 * 1.7
}

/// A part whose solid is more STEP than this (a bought-in model, most likely) has its mates'
/// sides on frames rather than on its faces: reading its faces would take a minute or more.
pub(super) const BIG_PART_BYTES: usize = 8 << 20;
/// Faces of parts are read until this far into the import (seconds); later sides go on frames.
pub(super) const FACES_UNTIL_SECONDS: f64 = 240.0;

/// How long the joints may be checked (seconds): the plugin has ten minutes for the whole import.
pub(super) const JOINT_CHECK_SECONDS: f64 = 240.0;
/// By when (seconds into the import) a check of the whole design has to be done: one of a design
/// with large bought-in parts takes minutes, and the plugin's ten minutes must hold the rest too.
pub(super) const LAST_CHECK_SECONDS: f64 = 420.0;
/// A design whose evaluation takes longer than this (seconds) isn't checked whole where the
/// stand-in can check it.
pub(super) const SLOW_EVAL_SECONDS: f64 = 30.0;
/// How many seeds one component pattern is taken with at most.
pub(super) const MAX_PATTERN_SEEDS: usize = 50;
/// How many instance names the mates use that the assembly doesn't hold are looked for by
/// their faces.
pub(super) const MAX_RENAMED: usize = 200;

/// The assembly as design JSON. `open` gives a referenced file by the path SolidWorks saved
/// (the caller finds it next to the assembly, by its name); a part not found keeps its place in
/// the structure without geometry.
pub fn convert_assembly(sw: &SwFile, name: &str, open: &mut dyn FnMut(&str) -> Option<SwFile>) -> Result<(Value, Report), String> {
    let tree = tree(sw).ok_or("the assembly has no component tree")?;
    let mut rep = Report::default();
    let mut next = 1i64;
    let mut nid = || {
        next += 1;
        next - 1
    };
    let mut components: Vec<Value> = Vec::new();
    let mut occurrences: Vec<Value> = Vec::new();
    let mut features: Vec<Value> = Vec::new();
    let mut comp_of: HashMap<String, i64> = HashMap::from([(tree.root.clone(), 0)]);
    let mut hidden: Vec<(i64, i64)> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let (mut parts, mut solids) = (0usize, 0usize);
    // breadth first, so each component's parent is where it is first placed
    let mut queue = std::collections::VecDeque::from([(tree.root.clone(), 0i64, 0usize)]);
    let mut expanded = std::collections::HashSet::new();
    while let Some((mid, comp, depth)) = queue.pop_front() {
        if !expanded.insert(mid.clone()) || depth > MAX_DEPTH {
            continue;
        }
        let Some(md) = tree.models.get(&mid) else { continue };
        for inst in &md.instances {
            let Some(child) = tree.models.get(&inst.model) else {
                rep.item("degraded", "Instances without a definition", &md.name, &format!("{}<{}>", inst.name, inst.number), "missing_definition");
                continue;
            };
            let Some(m) = placement(&inst.transform) else {
                rep.item("degraded", "Instances not placed", &md.name, &format!("{}<{}>: the transform is not a placement", inst.name, inst.number), "not_placed");
                continue;
            };
            let cid = match comp_of.get(&inst.model) {
                Some(&c) => c,
                None => {
                    let cid = nid();
                    comp_of.insert(inst.model.clone(), cid);
                    let short = if child.file.is_empty() { child.name.clone() } else { stem(&child.file) };
                    let mut c = json!({"id": cid, "name": short, "parent": comp,
                                       "metadata": {METADATA_KEY: {"file": basename(&child.file), "configuration": child.configuration, "document_type": child.doc_type}}});
                    if child.doc_type != "ASSEMBLY" {
                        parts += 1;
                        match open(&child.file) {
                            Some(part) => {
                                // the part's properties and material, as a part conversion takes them
                                let mut one = json!({"components": [{"id": 1}], "metadata": {}});
                                crate::props::apply(&part, &mut one, &[], METADATA_KEY);
                                for k in ["metadata", "properties"] {
                                    if let Some(o) = one["components"][0].get(k).and_then(Value::as_object) {
                                        for (key, v) in o {
                                            c[k][key] = v.clone();
                                        }
                                    }
                                }
                                let (step, _w, _left) = part_to_step(&part, &short);
                                match step {
                                    Some(step) => {
                                        // (smaller: a whole machine's parts must fit what a
                                        // plugin may hand over)
                                        let step = crate::step::compact(&step);
                                        solids += 1;
                                        features.push(json!({"id": nid(), "name": short, "suppressed": false, "component": cid,
                                                             "type": "import", "file": basename(&child.file), "step": step}));
                                    }
                                    // (a colour, `RAL 7016 - Anthrazitgrau`: taken as the finish of
                                    // what it is placed in, below)
                                    None if colour_of(&c).is_some() => parts -= 1,
                                    None => rep.item("degraded", "Parts without geometry", &short, "no solid in the part file", "no_geometry"),
                                }
                            }
                            None => missing.push(child.file.clone()),
                        }
                    } else if let Some(sub) = open(&child.file) {
                        // a subassembly's own properties (its part number and description)
                        let mut one = json!({"components": [{"id": 1}], "metadata": {}});
                        crate::props::apply(&sub, &mut one, &[], METADATA_KEY);
                        for k in ["metadata", "properties"] {
                            if let Some(o) = one["components"][0].get(k).and_then(Value::as_object) {
                                for (key, v) in o {
                                    if !(k == "metadata" && key == METADATA_KEY) {
                                        c[k][key] = v.clone();
                                    }
                                }
                            }
                        }
                    }
                    components.push(c);
                    cid
                }
            };
            let oid = nid();
            occurrences.push(json!({"id": oid, "component": cid, "parent": comp, "name": format!("{}:{}", inst.name, inst.number), "transform": m, "grounded": comp == 0}));
            if occurrences.len() > MAX_OCCURRENCES {
                return Err("too many instances".into());
            }
            if inst.suppressed || inst.hidden {
                hidden.push((comp, oid));
            }
            queue.push_back((inst.model.clone(), cid, depth + 1));
        }
    }
    // hidden placements: SolidCraft wants each one's whole path from the top
    let parent_of: HashMap<i64, Vec<(i64, i64)>> = occurrences.iter().fold(HashMap::new(), |mut m, o| {
        m.entry(o["component"].as_i64().unwrap_or(0)).or_default().push((o["parent"].as_i64().unwrap_or(0), o["id"].as_i64().unwrap_or(0)));
        m
    });
    fn paths(c: i64, up: &HashMap<i64, Vec<(i64, i64)>>, depth: usize) -> Vec<Vec<i64>> {
        if c == 0 {
            return vec![vec![]];
        }
        if depth > MAX_DEPTH {
            return vec![];
        }
        up.get(&c).map_or(vec![], |v| v.iter().flat_map(|(p, o)| paths(*p, up, depth + 1).into_iter().map(move |mut q| {
            q.push(*o);
            q
        })).take(10_000).collect())
    }
    let hidden_paths: Vec<Vec<i64>> = hidden.iter().flat_map(|(c, o)| paths(*c, &parent_of, 0).into_iter().map(move |mut p| {
        p.push(*o);
        p
    })).take(10_000).collect();
    // A part SolidWorks saved outside the assembly's folder can't be read (an importer reads
    // the assembly's folder and below): said apart from the parts the data doesn't hold.
    let (outside, missing) = split_missing(&tree.models.get(&tree.root).map_or(String::new(), |m| m.file.clone()), missing);
    if !outside.is_empty() {
        rep.item("degraded", "Parts outside the assembly's folder (import from a folder that holds them too)", name, &outside.join(", "), "part_outside");
    }
    if !missing.is_empty() {
        rep.item("degraded", "Parts not found next to the assembly", name, &missing.join(", "), "part_missing");
    }
    // A plugin hands over a design of at most 256 MiB: where the parts' solids come to more,
    // the largest (detailed bought-in models, mostly) stay placements without their solid,
    // named in the report, so that the rest comes over whole.
    let mut sizes: Vec<(usize, usize)> = features.iter().enumerate().filter_map(|(i, f)| f["step"].as_str().map(|s| (s.len(), i))).collect();
    let mut total: usize = sizes.iter().map(|s| s.0).sum();
    if total > STEP_BUDGET {
        sizes.sort_by(|a, b| b.cmp(a));
        let mut drop: Vec<usize> = Vec::new();
        for (len, i) in sizes {
            if total <= STEP_BUDGET {
                break;
            }
            total -= len;
            drop.push(i);
        }
        let mut names: Vec<String> = drop.iter().map(|&i| format!("{} ({} MB)", features[i]["name"].as_str().unwrap_or(""), features[i]["step"].as_str().map_or(0, str::len) >> 20)).collect();
        names.sort();
        solids -= drop.len();
        drop.sort_by(|a, b| b.cmp(a));
        for i in drop {
            features.remove(i);
        }
        rep.item("degraded", "Parts placed without their solid (the assembly's solids are more than SolidCraft takes from a plugin at once)", name, &names.join(", "), "part_too_large");
    }
    let mut design = json!({
        "format": FORMAT, "name": name, "units": "mm", "params": [],
        "metadata": {METADATA_KEY: {"converter": format!("sw2sc {} (plugin)", VERSION.trim())}},
        "components": components, "occurrences": occurrences, "features": features,
        "next_id": next,
    });
    if !hidden_paths.is_empty() {
        design["visibility"] = json!({"hidden_occurrences": hidden_paths});
    }
    // the assembly's own part number and description, as the design's
    {
        let mut one = json!({"components": [], "metadata": {}});
        crate::props::apply(sw, &mut one, &[], METADATA_KEY);
        if let Some(o) = one["metadata"].as_object() {
            for (k, v) in o {
                design["metadata"][k] = v.clone();
            }
        }
    }
    take_colours(&mut design, &mut rep);
    let n_occ = design["occurrences"].as_array().map_or(0, Vec::len);
    rep.summary = format!("{name}: {} components, {n_occ} placements; {solids} of {parts} parts with their solid", design["components"].as_array().map_or(0, Vec::len));
    Ok((design, rep))
}

/// The colour a part without a solid stands for, where its name or description names a RAL
/// colour (`RAL 7016 - Anthrazitgrau`, `Farbton - RAL 1003 Signalgelb`): SolidWorks
/// assemblies place such a part to say what they are painted.
pub(crate) fn colour_of(component: &Value) -> Option<String> {
    static RAL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RAL.get_or_init(|| regex::Regex::new(r"RAL\s*(\d{4})\s*(?:-\s*)?(\S.*)?$").unwrap());
    let texts = [component["name"].as_str(), component["properties"]["Benennung"].as_str(), component["metadata"]["description"].as_str()];
    texts.into_iter().flatten().find_map(|t| {
        let c = re.captures(t.trim())?;
        Some(match c.get(2) {
            Some(n) => format!("RAL {} {}", &c[1], n.as_str().trim()),
            None => format!("RAL {}", &c[1]),
        })
    })
}

/// Colour parts (`colour_of`, no solid) taken as the finish of each component they are placed
/// in (its `finish` property, as SolidCraft's bill of materials shows it; the design's own where
/// they are placed in it), and listed in the design's metadata. They stay placed.
pub(super) fn take_colours(design: &mut Value, rep: &mut Report) {
    let solid: HashSet<i64> = design["features"].as_array().map_or(HashSet::new(), |fs| fs.iter().filter_map(|f| f["component"].as_i64()).collect());
    let colours: HashMap<i64, String> = design["components"]
        .as_array()
        .map(|cs| cs.iter().filter(|c| c["id"].as_i64().is_some_and(|id| !solid.contains(&id))).filter_map(|c| Some((c["id"].as_i64()?, colour_of(c)?))).collect())
        .unwrap_or_default();
    if colours.is_empty() {
        return;
    }
    // what each colour is placed in (a component, or the design: 0)
    let mut finish: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for o in design["occurrences"].as_array().into_iter().flatten() {
        if let Some(c) = o["component"].as_i64().and_then(|c| colours.get(&c)) {
            let into = finish.entry(o["parent"].as_i64().unwrap_or(0)).or_default();
            if !into.contains(c) {
                into.push(c.clone());
            }
        }
    }
    let mut painted: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (into, cs) in &finish {
        let text = cs.join(", ");
        let target = design["components"].as_array_mut().and_then(|v| v.iter_mut().find(|c| c["id"].as_i64() == Some(*into)));
        let who = match target {
            Some(c) => {
                c["properties"]["finish"] = json!(text);
                c["name"].as_str().unwrap_or("").to_string()
            }
            None => {
                design["metadata"]["finish"] = json!(text);
                design["name"].as_str().unwrap_or("").to_string()
            }
        };
        for c in cs {
            painted.entry(c.clone()).or_default().push(who.clone());
        }
    }
    let mut all: Vec<&String> = colours.values().collect();
    all.sort();
    all.dedup();
    design["metadata"]["colours"] = json!(all);
    for (c, who) in &painted {
        rep.item("info", "Colours taken as the finish of what they are placed in", c, &who.join(", "), "colour_taken");
    }
}
