//! A SolidWorks assembly as a SolidCraft design (port of `sw2sc/model.py`'s tree and
//! `sw2sc/solidcraft.py`'s assembly conversion): each part or subassembly a component, each
//! placed instance an occurrence where SolidWorks placed it, each part's solid an import feature.
//!
//! `swXmlContents/COMPINSTANCETREE` holds the whole nested tree: the files referenced, every part
//! and subassembly definition (`swModel`) and each instance placed in a definition
//! (`swReference`, with its 4×4 transform in metres and its suppressed and hidden flags). The
//! transform is four groups of four: the images of X, Y and Z, then the translation; SolidCraft's
//! occurrence transform has the same layout (`m[column][row]`) in millimetres.

use std::collections::{BTreeMap, HashMap, HashSet};

use regex::Regex;
use serde_json::{json, Value};

use crate::convert::{Report, FORMAT, METADATA_KEY};
use crate::features::read::unescape;
use crate::mates::Entity;
use crate::step::{part_to_step, VERSION};
use crate::swfile::SwFile;

/// One placed instance inside a definition.
#[derive(Clone, Debug)]
pub struct Instance {
    pub name: String,
    pub number: i64,
    /// The definition placed (`swModel` id).
    pub model: String,
    pub suppressed: bool,
    pub hidden: bool,
    /// 16 numbers as stored (metres).
    pub transform: Vec<f64>,
}

/// A part or subassembly definition.
#[derive(Clone, Debug)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub configuration: String,
    /// SolidWorks' id of the configuration.
    pub configuration_id: Option<usize>,
    /// The box SolidWorks saved for this configuration, in the part's own coordinates, mm:
    /// the lower corner, then the upper. It is rough, and may be larger than the solid.
    pub bounds: Option<[f64; 6]>,
    /// The file as SolidWorks saved its path (another computer's, mostly).
    pub file: String,
    /// `PART` or `ASSEMBLY`.
    pub doc_type: String,
    pub instances: Vec<Instance>,
}

#[derive(Clone, Debug)]
pub struct Tree {
    pub models: HashMap<String, Model>,
    pub root: String,
}

pub(crate) fn attrs(tag: &str) -> HashMap<String, String> {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"(\w+)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
    re.captures_iter(tag).map(|c| {
        let value = c.get(2).or_else(|| c.get(3)).unwrap().as_str();
        (c[1].to_string(), unescape(value))
    }).collect()
}

/// The assembly's component tree, or None when the file has none.
pub fn tree(sw: &SwFile) -> Option<Tree> {
    parse_tree(&sw.xml("swXmlContents/COMPINSTANCETREE")?)
}

pub fn parse_tree(xml: &str) -> Option<Tree> {
    let files: HashMap<String, HashMap<String, String>> = Regex::new(r"<swFile\b[^>]*>").unwrap().find_iter(xml).map(|m| attrs(m.as_str())).filter_map(|a| Some((a.get("id")?.clone(), a))).collect();
    let mut models = HashMap::new();
    let mut model_order = Vec::new();
    let model_re = Regex::new(r"(?s)<swModel\b([^>]*?)(/>|>(.*?)</swModel>)").unwrap();
    let ref_re = Regex::new(r"<swReference\b[^>]*>").unwrap();
    for m in model_re.captures_iter(xml) {
        let a = attrs(&m[1]);
        let f = a.get("swFileRef").and_then(|r| files.get(r));
        let instances = m.get(3).map_or(vec![], |body| {
            ref_re
                .find_iter(body.as_str())
                .map(|r| {
                    let r = attrs(r.as_str());
                    // Keep an invalid transform distinct from an absent (identity) one.
                    let t: Vec<f64> = r.get("swTransform").map_or_else(Vec::new, |s| {
                        s.split_whitespace().map(str::parse).collect::<Result<Vec<_>, _>>()
                            .ok().filter(|t| t.len() == 16).unwrap_or_else(|| vec![f64::NAN])
                    });
                    Instance {
                        name: r.get("swName").cloned().unwrap_or_default(),
                        number: r.get("swReferenceNumber").and_then(|n| n.parse().ok()).unwrap_or(0),
                        model: r.get("swModelRef").cloned().unwrap_or_default(),
                        suppressed: r.get("swSuppressed").map(String::as_str) == Some("YES"),
                        hidden: r.get("swHidden").map(String::as_str) == Some("YES"),
                        transform: t,
                    }
                })
                .collect()
        });
        let md = Model {
            id: a.get("id").cloned().unwrap_or_default(),
            name: a.get("swName").cloned().unwrap_or_default(),
            configuration: a.get("swConfigurationName").cloned().unwrap_or_default(),
            configuration_id: a.get("swConfigurationId").and_then(|n| n.parse().ok()),
            bounds: a.get("swBoundingBox").and_then(|b| {
                let v: Vec<f64> = b.split_whitespace().filter_map(|n| n.parse::<f64>().ok()).map(|n| n * 1000.0).collect();
                <[f64; 6]>::try_from(v).ok().filter(|v| v.iter().all(|n| n.is_finite()) && (0..3).all(|k| v[k] <= v[k + 3]))
            }),
            file: f.and_then(|f| f.get("swPath")).cloned().unwrap_or_default(),
            doc_type: f.and_then(|f| f.get("swDocType")).cloned().unwrap_or_default(),
            instances,
        };
        if !models.contains_key(&md.id) {
            model_order.push(md.id.clone());
        }
        models.insert(md.id.clone(), md);
    }
    // the root: the most recent configuration's model, else the one nobody places
    let confs: Vec<HashMap<String, String>> = Regex::new(r"<swConfiguration\b[^>]*>").unwrap().find_iter(xml).map(|m| attrs(m.as_str())).collect();
    let root = confs
        .iter()
        .find(|c| c.get("swMostRecentConfiguration").map(String::as_str) == Some("YES") && c.get("swModelRef").is_some_and(|m| models.contains_key(m)))
        .or_else(|| confs.iter().find(|c| c.get("swModelRef").is_some_and(|m| models.contains_key(m))))
        .and_then(|c| c.get("swModelRef").cloned())
        .or_else(|| {
            let used: HashSet<&String> = models.values().flat_map(|m| m.instances.iter().map(|i| &i.model)).collect();
            model_order.iter().find(|k| !used.contains(k)).or_else(|| model_order.first()).cloned()
        })?;
    Some(Tree { models, root })
}

/// The streams of an assembly file its conversion reads: its tree and features
/// (`swXmlContents/...`), its properties (`docProps/...`) and its mates (`...MatesList`). The
/// rest (display data, previews) can run to hundreds of megabytes.
pub fn assembly_stream(name: &str) -> bool {
    name.starts_with("swXmlContents/") || name.starts_with("docProps/") || name.ends_with("MatesList")
}

/// The file name of a path SolidWorks saved (with either kind of slash).
pub fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Where to look below the assembly's folder for a file SolidWorks saved outside it: the saved
/// path's ends with at least one folder, longest first, without its drive (`…\bought\maker\
/// a.sldprt`: `…/bought/maker/a.sldprt` … `maker/a.sldprt`). The assembly and its parts are
/// often saved in folder trees that share nothing but the drive (a synced desktop, a document
/// library), so where both meet tells nothing.
pub fn saved_path_ends(file: &str) -> Vec<String> {
    let f: Vec<&str> = file.split(['\\', '/']).filter(|s| !s.is_empty() && !s.ends_with(':')).collect();
    (0..f.len().saturating_sub(1)).map(|k| f[k..].join("/")).collect()
}

/// Where to look below the root assembly's folder for a file its tree names, in turn: the
/// file's path below the root's folder when SolidWorks saved it there, the saved path's ends
/// (`saved_path_ends`), its bare name. A name can stand for different files in different
/// folders (a copy of a subassembly with older parts); the saved path tells which one
/// SolidWorks opened.
pub fn lookup_paths(root_file: &str, file: &str) -> Vec<String> {
    let root_dir = root_file.rsplit_once(['\\', '/']).map_or(String::new(), |(d, _)| d.to_lowercase().replace('/', "\\"));
    let lower = file.to_lowercase().replace('/', "\\");
    let mut out = Vec::new();
    if !root_dir.is_empty() && lower.starts_with(&format!("{root_dir}\\")) {
        // (cut by folders, not bytes: lowercasing can change a name's length)
        let below: Vec<&str> = file.split(['\\', '/']).skip(root_dir.matches('\\').count() + 1).collect();
        out.push(below.join("/"));
    }
    out.extend(saved_path_ends(file));
    out.push(basename(file).to_string());
    // (a saved path never leads out of the folder searched)
    out.retain(|p| !p.split('/').any(|s| s == ".."));
    out
}

/// The parts not found, as (those SolidWorks saved outside the assembly's folder, each with the
/// folder it was saved in; the others' file names), each sorted and once.
fn split_missing(root_file: &str, missing: Vec<String>) -> (Vec<String>, Vec<String>) {
    let dir_of = |p: &str| -> Vec<String> {
        let mut v: Vec<String> = p.split(['\\', '/']).filter(|s| !s.is_empty()).map(String::from).collect();
        v.pop();
        v
    };
    let root = dir_of(root_file);
    let (mut outside, mut absent) = (Vec::new(), Vec::new());
    for f in missing {
        let dir = dir_of(&f);
        let common = root.iter().zip(&dir).take_while(|(a, b)| a.to_lowercase() == b.to_lowercase()).count();
        // (outside: below a folder the assembly isn't in, where both paths share the drive)
        if !root.is_empty() && common > 0 && common < root.len() {
            outside.push(format!("{} (saved in {})", basename(&f), dir.join("\\")));
        } else {
            absent.push(basename(&f).to_string());
        }
    }
    for v in [&mut outside, &mut absent] {
        v.sort();
        v.dedup();
    }
    (outside, absent)
}

pub(crate) fn stem(path: &str) -> String {
    let b = basename(path);
    b.rsplit_once('.').map_or(b, |(s, _)| s).to_string()
}

/// SolidWorks' transform as SolidCraft's occurrence transform (mm), made orthonormal where the
/// stored numbers carry noise; None when it isn't a placement (a scale or a mirror).
pub fn placement(t: &[f64]) -> Option<Value> {
    if t.is_empty() {
        return Some(json!([[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]]));
    }
    if t.len() != 16 || t.iter().any(|v| !v.is_finite()) || t[12..15].iter().any(|v| v.abs() > 1e6) {
        return None;
    }
    let col = |c: usize| [t[4 * c], t[4 * c + 1], t[4 * c + 2]];
    let ax = [col(0), col(1), col(2)];
    // Correct small numerical drift only. Reflections and scales cannot be
    // represented by an occurrence rotation.
    if ax.iter().any(|&v| (dot(v, v) - 1.0).abs() > 1e-4)
        || [(0, 1), (0, 2), (1, 2)].iter().any(|&(i, j)| dot(ax[i], ax[j]).abs() > 1e-4)
        || dot(cross(ax[0], ax[1]), ax[2]) <= 0.0
    {
        return None;
    }
    let norm = |v: [f64; 3]| {
        let n = dot(v, v).sqrt();
        (n > 0.0).then(|| v.map(|x| x / n))
    };
    let x = norm(col(0))?;
    let y0 = col(1);
    let d = x[0] * y0[0] + x[1] * y0[1] + x[2] * y0[2];
    let y = norm([y0[0] - d * x[0], y0[1] - d * x[1], y0[2] - d * x[2]])?;
    let z = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    Some(json!([[x[0], x[1], x[2], 0.0], [y[0], y[1], y[2], 0.0], [z[0], z[1], z[2], 0.0], [t[12] * 1000.0, t[13] * 1000.0, t[14] * 1000.0, 1.0]]))
}

const MAX_DEPTH: usize = 32;
const MAX_OCCURRENCES: usize = 100_000;
/// How many evaluations the search for joints that would move parts may take.
const MAX_CHECKS: usize = 60;
/// The same on the stand-in of small cubes, where a check is quick.
const MAX_PROXY_CHECKS: usize = 600;
/// How much of the parts' solids (STEP text) one design may carry: a plugin hands over at most
/// 256 MiB, and the rest of the design and the joints take some room too.
const STEP_BUDGET: usize = 236 << 20;

/// The largest design SolidCraft's `evaluate` stages (256 MiB), with room to spare.
pub const EVAL_LIMIT: usize = 240 << 20;

/// Whether the design is too large to be evaluated whole: its parts' solids (STEP text) alone
/// come near the limit.
fn too_large(design: &Value) -> bool {
    step_bytes(design["features"].as_array().map_or(&[], |v| v.as_slice()), None) + (8 << 20) > EVAL_LIMIT
}

/// The STEP text of the features (of one component's, where given).
fn step_bytes(feats: &[Value], component: Option<i64>) -> usize {
    feats.iter().filter(|f| component.is_none_or(|c| f["component"] == c)).filter_map(|f| f["step"].as_str()).map(str::len).sum()
}

/// About how long (seconds) a rebuild of solids from this much STEP takes: reading the STEP is
/// most of it (84 MB in 137 s, with or without SMLib's check).
fn rebuild_seconds(step: usize) -> f64 {
    step as f64 / 1e6 * 1.7
}

/// A part whose solid is more STEP than this (a bought-in model, most likely) has its mates'
/// sides on frames rather than on its faces: reading its faces would take a minute or more.
const BIG_PART_BYTES: usize = 8 << 20;
/// Faces of parts are read until this far into the import (seconds); later sides go on frames.
const FACES_UNTIL_SECONDS: f64 = 240.0;

/// How long the joints may be checked (seconds): the plugin has ten minutes for the whole import.
const JOINT_CHECK_SECONDS: f64 = 240.0;
/// By when (seconds into the import) a check of the whole design has to be done: one of a design
/// with large bought-in parts takes minutes, and the plugin's ten minutes must hold the rest too.
const LAST_CHECK_SECONDS: f64 = 420.0;
/// A design whose evaluation takes longer than this (seconds) isn't checked whole where the
/// stand-in can check it.
const SLOW_EVAL_SECONDS: f64 = 30.0;
/// How many seeds one component pattern is taken with at most.
const MAX_PATTERN_SEEDS: usize = 50;
/// How many instance names the mates use that the assembly doesn't hold are looked for by
/// their faces.
const MAX_RENAMED: usize = 200;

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
fn take_colours(design: &mut Value, rep: &mut Report) {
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

/// Rotates `v` by the occurrence transform's rotation, transposed (world to part).
fn to_local(m: &Value, v: [f64; 3], point: bool) -> [f64; 3] {
    let c = |i: usize, k: usize| m[i][k].as_f64().unwrap_or(if i == k { 1.0 } else { 0.0 });
    let w = if point { [v[0] - c(3, 0), v[1] - c(3, 1), v[2] - c(3, 2)] } else { v };
    [0, 1, 2].map(|i| (0..3).map(|k| c(i, k) * w[k]).sum())
}

/// A point or direction of the part in the assembly's frame.
fn to_world(m: &Value, v: [f64; 3], point: bool) -> [f64; 3] {
    let c = |i: usize, k: usize| m[i][k].as_f64().unwrap_or(if i == k { 1.0 } else { 0.0 });
    [0, 1, 2].map(|k| (0..3).map(|i| c(i, k) * v[i]).sum::<f64>() + if point { c(3, k) } else { 0.0 })
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// A unit direction across `z`.
fn across(z: [f64; 3]) -> [f64; 3] {
    let e = if z[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let x = cross(z, e);
    let n = dot(x, x).sqrt();
    x.map(|v| v / n)
}

fn v3(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Flat faces identified by the same feature, save stamp and local index as a mate.
/// The tag is checked on the face itself, after the transmit stream has been parsed.
fn saved_planes(sw: &SwFile, keys: &HashSet<crate::mates::FaceKey>, expired: &dyn Fn() -> bool) -> (HashMap<crate::mates::FaceKey, Vec<([f64; 3], [f64; 3])>>, HashSet<crate::mates::FaceKey>) {
    use crate::parasolid::F;
    let mut out: HashMap<_, Vec<_>> = HashMap::new();
    let (mut seen, mut ambiguous) = (HashSet::new(), HashSet::new());
    let prefixes: HashSet<[u8; 8]> = keys.iter().map(|k| {
        let mut b = [0; 8];
        b[..4].copy_from_slice(&k.feature.to_be_bytes());
        b[4..].copy_from_slice(&k.stamp.to_be_bytes());
        b
    }).collect();
    for (_, bytes) in crate::step::parasolid_sources(sw) {
        if expired() { return (HashMap::new(), HashSet::new()); }
        if !bytes.windows(8).any(|b| prefixes.contains(b)) { continue; }
        let Ok(part) = crate::parasolid::read(&bytes) else { continue };
        let mut names = HashMap::new();
        for face in part.of_type("FACE") {
            if expired() { return (HashMap::new(), HashSet::new()); }
            let mut face_keys = HashSet::new();
            let surf = part.get(face.p("surface")).filter(|s| s.name == "PLANE");
            let (mut a, mut hops) = (face.p("attributes_groups"), 0);
            while hops < 64 {
                let Some(attr) = part.get(a).filter(|n| n.name == "ATTRIBUTE") else { break };
                hops += 1;
                let definition = attr.p("definition");
                let name = names.entry(definition).or_insert_with(|| {
                    let Some(id) = part.get(definition).and_then(|d| part.get(d.p("identifier"))) else { return String::new() };
                    match id.get("string") {
                        Some(F::List(v)) => v.iter().map(F::ch).collect(),
                        Some(F::Char(c)) => c.to_string(),
                        _ => String::new(),
                    }
                });
                if name == "FACE_ID_2001" {
                    let vals: Vec<i64> = attr.get("fields").map_or(&[][..], F::list).iter()
                        .filter_map(|p| part.get(p.ptr()).filter(|n| n.name == "INT_VALUES"))
                        .flat_map(|n| n.get("values").map_or(&[][..], F::list).iter().map(F::int)).collect();
                    if vals.len() >= 5 && (0..=u32::MAX as i64).contains(&vals[1]) && (0..=u32::MAX as i64).contains(&vals[2]) && (0..=u32::MAX as i64).contains(&vals[4]) {
                        let key = crate::mates::FaceKey { feature: vals[1] as u32, stamp: vals[2] as u32, local: vals[4] as u32 };
                        if keys.contains(&key) && face_keys.insert(key) {
                            if !seen.insert(key) { ambiguous.insert(key); }
                            let values = out.entry(key).or_default();
                            if let Some(surf) = surf {
                                let (p, n) = (surf.v("pvec").map(|v| v * 1000.0), surf.v("normal"));
                                if p.iter().chain(n.iter()).all(|v| v.is_finite()) && (dot(n, n) - 1.0).abs() < 1e-6 {
                                    let n = if face.c("sense") == '-' { n.map(|v| -v) } else { n };
                                    values.push((p, n));
                                }
                            }
                        }
                    }
                }
                a = attr.p("next");
            }
        }
    }
    (out, ambiguous)
}

type Round = ([f64; 3], [f64; 3], f64);
type FaceKey = crate::mates::FaceKey;

#[derive(Default)]
struct SavedRounds {
    cylinders: HashMap<FaceKey, Vec<Round>>,
    circles: HashMap<[FaceKey; 2], Vec<Round>>,
}

fn coaxial(a: Round, b: Round) -> bool {
    let (p, d, r) = a;
    let (q, e, s) = b;
    let w = [0, 1, 2].map(|i| q[i] - p[i]);
    let along = dot(w, d);
    dot(d, e).abs() > 1.0 - 1e-6 && (r - s).abs() < 1e-3
        && (dot(w, w) - along * along).max(0.0).sqrt() < 1e-3
}

/// Explicit coincident faces must already meet within kernel precision: a looser tolerance can
/// let SolidCraft solve an almost-coincident pair by moving a placed occurrence.
fn explicit_coincident_holds(a: &Entity, b: &Entity, axis_on_plane: bool) -> bool {
    const DISTANCE_MM: f64 = 1e-9;
    const ANGLE_SIN: f64 = 1e-12;
    let parallel = dot(cross(a.dir, b.dir), cross(a.dir, b.dir)).sqrt() < ANGLE_SIN;
    let w = [0, 1, 2].map(|i| b.point[i] - a.point[i]);
    if axis_on_plane {
        dot(a.dir, b.dir).abs() < ANGLE_SIN && dot(w, a.dir).abs() < DISTANCE_MM
    } else if a.kind == "cylinder" && b.kind == "cylinder" {
        // SolidCraft 0.79 solved these as cylindrical joints; the explicit pairs below moved a
        // placed component even when either one was added alone. Leave this form out until the
        // solver can preserve its placement exactly.
        false
    } else {
        parallel && crate::mates::offset(a, b).abs() < DISTANCE_MM
    }
}

/// Read cylinders and full circular edges only where the saved face tags identify them.
/// A circular curve must bound a planar face and a coaxial cylinder of the same radius.
fn saved_rounds(sw: &SwFile, keys: &HashSet<FaceKey>, circles: &HashSet<[FaceKey; 2]>, expired: &dyn Fn() -> bool) -> SavedRounds {
    use crate::parasolid::F;
    let mut out = SavedRounds::default();
    let prefixes: HashSet<[u8; 8]> = keys.iter().map(|k| {
        let mut b = [0; 8];
        b[..4].copy_from_slice(&k.feature.to_be_bytes());
        b[4..].copy_from_slice(&k.stamp.to_be_bytes());
        b
    }).collect();
    for (_, bytes) in crate::step::parasolid_sources(sw) {
        if expired() { return SavedRounds::default(); }
        if !bytes.windows(8).any(|b| prefixes.contains(b)) { continue; }
        let Ok(part) = crate::parasolid::read(&bytes) else { continue };
        let mut tagged: HashMap<i64, Vec<FaceKey>> = HashMap::new();
        let mut names = HashMap::new();
        for face in part.of_type("FACE") {
            if expired() { return SavedRounds::default(); }
            let mut a = face.p("attributes_groups");
            for _ in 0..64 {
                let Some(attr) = part.get(a).filter(|n| n.name == "ATTRIBUTE") else { break };
                let definition = attr.p("definition");
                let name = names.entry(definition).or_insert_with(|| {
                    let Some(id) = part.get(definition).and_then(|d| part.get(d.p("identifier"))) else { return String::new() };
                    match id.get("string") {
                        Some(F::List(v)) => v.iter().map(F::ch).collect(),
                        Some(F::Char(c)) => c.to_string(),
                        _ => String::new(),
                    }
                });
                if name == "FACE_ID_2001" {
                    let vals: Vec<i64> = attr.get("fields").map_or(&[][..], F::list).iter()
                        .filter_map(|p| part.get(p.ptr()).filter(|n| n.name == "INT_VALUES"))
                        .flat_map(|n| n.get("values").map_or(&[][..], F::list).iter().map(F::int)).collect();
                    if vals.len() >= 5 && [vals[1], vals[2], vals[4]].iter().all(|&v| (0..=u32::MAX as i64).contains(&v)) {
                        let key = FaceKey { feature: vals[1] as u32, stamp: vals[2] as u32, local: vals[4] as u32 };
                        if keys.contains(&key) {
                            tagged.entry(face.index).or_default().push(key);
                            if let Some(surf) = part.get(face.p("surface")).filter(|s| s.name == "CYLINDER") {
                                if let Some(round) = round_surface(surf.v("pvec"), surf.v("axis"), surf.r("radius")) {
                                    out.cylinders.entry(key).or_default().push(round);
                                }
                            }
                        }
                    }
                }
                a = attr.p("next");
            }
        }
        if circles.is_empty() { continue; }
        for edge in part.of_type("EDGE") {
            if expired() { return SavedRounds::default(); }
            let Some(curve) = part.get(edge.p("curve")).filter(|c| c.name == "CIRCLE") else { continue };
            let Some(fin) = part.get(edge.p("fin")) else { continue };
            let Some(other) = part.get(fin.p("other")) else { continue };
            // A single-edge loop establishes that the curve is a complete circle.
            if fin.p("forward") != fin.index || other.p("forward") != other.index { continue; }
            let (Some(l), Some(r)) = (part.get(fin.p("loop")), part.get(other.p("loop"))) else { continue };
            let (Some(left), Some(right)) = (tagged.get(&l.p("face")), tagged.get(&r.p("face"))) else { continue };
            let (Some(lf), Some(rf)) = (part.get(l.p("face")), part.get(r.p("face"))) else { continue };
            let (Some(ls), Some(rs)) = (part.get(lf.p("surface")), part.get(rf.p("surface"))) else { continue };
            let cy = if ls.name == "PLANE" && rs.name == "CYLINDER" { rs }
                else if rs.name == "PLANE" && ls.name == "CYLINDER" { ls } else { continue };
            let Some(circle) = round_surface(curve.v("centre"), curve.v("normal"), curve.r("radius")) else { continue };
            let Some(cylinder) = round_surface(cy.v("pvec"), cy.v("axis"), cy.r("radius")) else { continue };
            if !coaxial(circle, cylinder) { continue; }
            for &a in left { for &b in right {
                let pair = if a < b { [a, b] } else { [b, a] };
                if circles.contains(&pair) { out.circles.entry(pair).or_default().push(circle); }
            }}
        }
    }
    out
}

fn round_surface(p: [f64; 3], d: [f64; 3], r: f64) -> Option<Round> {
    (p.iter().chain(d.iter()).all(|v| v.is_finite()) && (dot(d, d) - 1.0).abs() < 1e-6 && r.is_finite() && r > 1e-7)
        .then_some((p.map(|v| v * 1000.0), d, r * 1000.0))
}

fn explicit_face_identity(face: &str) -> Option<(u32, u32)> {
    let mut fields = face.split(',');
    if !matches!(fields.next()?, "moFromSktEntSurfIdRep_c" | "moSimpleSurfIdRep_c") { return None; }
    let feature = fields.next()?.parse().ok()?;
    let local = fields.next()?.parse().ok()?;
    fields.next().is_none().then_some((feature, local))
}

fn unique_saved_round(stamps: &HashSet<i64>, matches: usize, rounds: &[Round]) -> Option<Round> {
    (stamps.len() == 1 && matches == 1 && rounds.len() == 1).then(|| rounds[0])
}

type SavedSurface = (&'static str, [f64; 3], [f64; 3], Option<f64>);

fn unique_saved_surface(stamps: &HashSet<i64>, matches: usize, surfaces: &[SavedSurface]) -> Option<SavedSurface> {
    (stamps.len() == 1 && matches == 1 && surfaces.len() == 1).then(|| surfaces[0])
}

/// Resolve a direct saved face identity to one unique plane or cylinder in the part's
/// Parasolid records. Both reference forms omit the stamp, so it must be recovered uniquely.
fn saved_explicit_surface(part: &SwFile, face: &str, expired: &dyn Fn() -> bool) -> Option<SavedSurface> {
    use crate::parasolid::F;
    let (feature, local) = explicit_face_identity(face)?;
    let (mut stamps, mut matches, mut surfaces) = (HashSet::new(), 0usize, Vec::new());
    for (_, bytes) in crate::step::parasolid_sources(part) {
        if expired() { return None; }
        let Ok(ps) = crate::parasolid::read(&bytes) else { continue };
        let mut names = HashMap::new();
        for f in ps.of_type("FACE") {
            if expired() { return None; }
            let (mut a, mut hops, mut face_stamps) = (f.p("attributes_groups"), 0, HashSet::new());
            while hops < 64 {
                let Some(attr) = ps.get(a).filter(|n| n.name == "ATTRIBUTE") else { break };
                hops += 1;
                let definition = attr.p("definition");
                let name = names.entry(definition).or_insert_with(|| {
                    let Some(id) = ps.get(definition).and_then(|d| ps.get(d.p("identifier"))) else { return String::new() };
                    match id.get("string") { Some(F::List(v)) => v.iter().map(F::ch).collect(), Some(F::Char(c)) => c.to_string(), _ => String::new() }
                });
                if name == "FACE_ID_2001" {
                    let vals: Vec<i64> = attr.get("fields").map_or(&[][..], F::list).iter()
                        .filter_map(|p| ps.get(p.ptr()).filter(|n| n.name == "INT_VALUES"))
                        .flat_map(|n| n.get("values").map_or(&[][..], F::list).iter().map(F::int)).collect();
                    if vals.len() >= 5 && vals[1] == feature as i64 && vals[4] == local as i64
                        && (0..=u32::MAX as i64).contains(&vals[2]) {
                        face_stamps.insert(vals[2]);
                    }
                }
                a = attr.p("next");
            }
            if face_stamps.is_empty() { continue; }
            matches += 1;
            stamps.extend(face_stamps);
            let Some(surface) = ps.get(f.p("surface")) else { continue };
            match surface.name.as_str() {
                "PLANE" => {
                    let p = surface.v("pvec");
                    let n = surface.v("normal");
                    let length = dot(n, n).sqrt();
                    if length.is_finite() && length > 1e-12 {
                        surfaces.push(("plane", p.map(|v| v * 1000.0), n.map(|v| v / length), None));
                    }
                }
                "CYLINDER" => {
                    if let Some((p, d, r)) = round_surface(surface.v("pvec"), surface.v("axis"), surface.r("radius")) {
                        surfaces.push(("cylinder", p, d, Some(r)));
                    }
                }
                _ => {}
            }
        }
    }
    unique_saved_surface(&stamps, matches, &surfaces)
}

type ExplicitPlane = ([f64; 3], [f64; 3]);

fn explicit_parallel_pair_holds(a: &Entity, b: &Entity) -> bool {
    a.kind == "plane" && b.kind == "plane" && dot(a.dir, b.dir).abs() > 1.0 - 1e-6
}

/// A saved component segment must name the current definition exactly. Require the exact
/// instance and one matching design occurrence at each level so nested sides cannot bind by name.
fn strict_occurrence_chain<'a>(tree: &'a Tree, occs: &[Value], component: &str) -> Option<(Vec<Value>, &'a Model)> {
    let mut model = tree.models.get(&tree.root)?;
    let mut parent = json!(0);
    let mut path = Vec::new();
    for seg in component.split('/') {
        let (inst_name, owner) = seg.rsplit_once('@')?;
        if owner != model.name { return None; }
        let (base, number) = inst_name.rsplit_once('-')?;
        let number: i64 = number.parse().ok()?;
        let insts: Vec<_> = model.instances.iter().filter(|i| i.number == number && i.name == base).collect();
        if insts.len() != 1 { return None; }
        let occurrence_name = format!("{}:{}", insts[0].name, insts[0].number);
        let found: Vec<_> = occs.iter().filter(|o| o["parent"] == parent && o["name"].as_str() == Some(occurrence_name.as_str())).collect();
        if found.len() != 1 { return None; }
        path.push(found[0].clone());
        parent = found[0]["component"].clone();
        model = tree.models.get(&insts[0].model)?;
    }
    Some((path, model))
}

fn placed_explicit_plane(plane: ExplicitPlane, chain: &[Value]) -> Option<ExplicitPlane> {
    let mut it = chain.iter();
    let mut transform = it.next()?.get("transform")?.clone();
    for occurrence in it { transform = compose(&transform, occurrence.get("transform")?); }
    let point = to_world(&transform, plane.0, true);
    let normal = to_world(&transform, plane.1, false);
    (point.iter().chain(normal.iter()).all(|v| v.is_finite())).then_some((point, normal))
}

/// Recover only two explicit saved planar sides. The shared saved-surface lookup enforces a
/// unique FACE_ID_2001 identity and supported surface; occurrence owners and placement are checked here.
fn recover_explicit_parallel_sides(tree: &Tree, mates: &mut [crate::mates::Mate], occs: &[Value], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) -> HashSet<String> {
    let mut recovered = HashSet::new();
    let mut cache: HashMap<(String, String), Option<SavedSurface>> = HashMap::new();
    for mate in mates.iter_mut().filter(|m| m.kind == "Parallel" && m.side_refs.len() == 2 && m.entities.len() < 2 && m.side_refs.iter().all(|s| explicit_face_identity(&s.face).is_some())) {
        if expired() { return recovered; }
        let mut pair = Vec::new();
        let mut owners = Vec::new();
        for side in &mate.side_refs {
            let Some((chain, model)) = strict_occurrence_chain(tree, occs, &side.component) else { pair.clear(); break; };
            if model.doc_type != "PART" { pair.clear(); break; }
            let key = (model.id.clone(), side.face.clone());
            let saved = if let Some(found) = cache.get(&key) {
                *found
            } else {
                let found = open(&model.file).and_then(|part| saved_explicit_surface(&part, &side.face, expired));
                cache.insert(key, found);
                found
            };
            let Some(("plane", point, normal, None)) = saved else { pair.clear(); break; };
            if !point.iter().chain(normal.iter()).all(|v| v.is_finite()) { pair.clear(); break; }
            let Some((point, normal)) = placed_explicit_plane((point, normal), &chain) else { pair.clear(); break; };
            pair.push(Entity { kind: "plane", component: Some(side.component.clone()), face: Some(side.face.clone()), point, dir: normal, radius: None });
            owners.push(chain.first().and_then(|o| o["id"].as_i64()));
        }
        if pair.len() != 2 || owners.len() != 2 || owners[0].is_none() || owners[1].is_none() || owners[0] == owners[1] { continue; }
        if !explicit_parallel_pair_holds(&pair[0], &pair[1]) { continue; }
        if mate.entities.is_empty() || mate.entities.len() == 1 && mate.entities.iter().all(|e| pair.iter().any(|p| e.component == p.component && e.face == p.face)) {
            mate.entities = pair;
            recovered.insert(mate.name.clone());
        }
    }
    recovered
}

/// Where SolidCraft puts a joint on a planar face (`face_center`): the centre of the area its
/// outer boundary encloses, holes not taken off (`model.faces`' centroid takes them off). Found
/// from the face's edges (`model.edges`: start, middle and end, a curved one taken as the arc of
/// a circle through them), chained into loops; the outer loop is the one enclosing the most.
/// None where the edges don't close into loops.
fn outer_centre(face: &Value, edges: &[Value]) -> Option<[f64; 3]> {
    let name = face["name"].as_str()?;
    let (n, c0) = (v3(&face["plane_normal"])?, v3(&face["centroid"])?);
    let (u, v) = (across(n), cross(n, across(n)));
    let flat = |p: [f64; 3]| -> [f64; 2] {
        let w = [p[0] - c0[0], p[1] - c0[1], p[2] - c0[2]];
        [dot(w, u), dot(w, v)]
    };
    let close = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-4;
    // each edge as points along it, in the face's plane
    let mut pieces: Vec<Vec<[f64; 2]>> = Vec::new();
    for g in edges.iter().filter(|g| g["name"].as_str().is_some_and(|x| x.split('|').any(|p| p == name))) {
        let (s, m, e) = (flat(v3(&g["start"])?), flat(v3(&g["mid"])?), flat(v3(&g["end"])?));
        let full = close(s, e);
        let chord = [e[0] - s[0], e[1] - s[1]];
        let off = if full { f64::INFINITY } else { ((m[0] - s[0]) * chord[1] - (m[1] - s[1]) * chord[0]).abs() / chord[0].hypot(chord[1]) };
        if off < 1e-6 {
            pieces.push(vec![s, e]);
            continue;
        }
        // the circle through the three points (a whole circle: its middle across from its start)
        let (centre, r) = if full {
            let c = [(s[0] + m[0]) / 2.0, (s[1] + m[1]) / 2.0];
            (c, (s[0] - c[0]).hypot(s[1] - c[1]))
        } else {
            let (ax, ay, bx, by, cx, cy) = (s[0], s[1], m[0], m[1], e[0], e[1]);
            let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
            if d.abs() < 1e-12 {
                return None;
            }
            let (a2, b2, c2) = (ax * ax + ay * ay, bx * bx + by * by, cx * cx + cy * cy);
            let c = [(a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d, (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d];
            (c, (ax - c[0]).hypot(ay - c[1]))
        };
        let ang = |p: [f64; 2]| (p[1] - centre[1]).atan2(p[0] - centre[0]);
        let (a0, am) = (ang(s), ang(m));
        let tau = std::f64::consts::TAU;
        // the sweep from start through the middle to the end (a whole turn for a circle)
        let sweep = if full {
            tau * if (am - a0).rem_euclid(tau) < std::f64::consts::PI { 1.0 } else { -1.0 }
        } else {
            let (to_m, to_e) = ((am - a0).rem_euclid(tau), (ang(e) - a0).rem_euclid(tau));
            if to_m < to_e { to_e } else { to_e - tau }
        };
        let k = 256;
        pieces.push((0..=k).map(|i| {
            let t = a0 + sweep * i as f64 / k as f64;
            [centre[0] + r * t.cos(), centre[1] + r * t.sin()]
        }).collect());
    }
    // chained into loops, end to start (an edge may run either way)
    let mut loops: Vec<Vec<[f64; 2]>> = Vec::new();
    while let Some(first) = pieces.pop() {
        let mut lp = first;
        while !close(lp[0], *lp.last().unwrap()) {
            let end = *lp.last().unwrap();
            let k = pieces.iter().position(|p| close(p[0], end) || close(*p.last().unwrap(), end))?;
            let mut p = pieces.swap_remove(k);
            if !close(p[0], end) {
                p.reverse();
            }
            lp.extend(p.into_iter().skip(1));
        }
        loops.push(lp);
    }
    // each loop's area and centre (shoelace); the outer one encloses the most
    let (mut best, mut most) = (None, 0.0f64);
    for lp in &loops {
        let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
        for w in lp.windows(2) {
            let cr = w[0][0] * w[1][1] - w[1][0] * w[0][1];
            a += cr;
            cx += (w[0][0] + w[1][0]) * cr;
            cy += (w[0][1] + w[1][1]) * cr;
        }
        if a.abs() > most {
            most = a.abs();
            best = Some([cx / (3.0 * a), cy / (3.0 * a)]);
        }
    }
    let b = best?;
    Some([0, 1, 2].map(|k| c0[k] + b[0] * u[k] + b[1] * v[k]))
}

/// The face of a part (as `model.faces` gives them, in the part's frame) a mate names: a plane
/// through the point with the normal, or a cylinder of the radius about the axis; the nearest.
fn face_for(faces: &[Value], e: &Entity, p: [f64; 3], d: [f64; 3]) -> Option<Value> {
    let tol = 0.01;
    faces
        .iter()
        .filter_map(|f| {
            let c = v3(&f["centroid"])?;
            if e.kind == "plane" {
                let n = v3(&f["plane_normal"])?;
                (dot(n, d).abs() > 1.0 - 1e-6 && dot([c[0] - p[0], c[1] - p[1], c[2] - p[2]], d).abs() < tol).then_some(())?;
            } else {
                let cy = &f["cylinder"];
                let (o, a, r) = (v3(&cy["origin"])?, v3(&cy["axis"])?, cy["radius"].as_f64()?);
                let w = [p[0] - o[0], p[1] - o[1], p[2] - o[2]];
                let along = dot(w, a);
                let off = (dot(w, w) - along * along).max(0.0).sqrt();
                (dot(a, d).abs() > 1.0 - 1e-6 && off < tol && (r - e.radius.unwrap_or(0.0)).abs() < tol).then_some(())?;
            }
            let gap = (0..3).map(|k| (c[k] - p[k]).powi(2)).sum::<f64>();
            Some((gap, f.clone()))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|x| x.1)
}

/// The placements a mate's instance name means, from the top down: `part-1@assembly` (as it was
/// named when mated) is the top level's placement of that number whose name is or holds the
/// part's name (parts renamed since keep their old name in the mate); `sub-1@top/part-1@sub` is
/// that placement inside the subassembly's. None when no single one does.
fn occurrence_for(occs: &[Value], component: &str) -> Option<Vec<Value>> {
    let mut path: Vec<Value> = Vec::new();
    let mut parent = json!(0);
    // (a part renamed since the mate was made keeps its old name in the mate: a drawing-type
    // prefix such as `F-001-` changed to `A-001-`, with the number after it the same)
    let core = |s: &str| -> String {
        let b = s.as_bytes();
        let pre = b.len() > 6 && b[0].is_ascii_uppercase() && b[1] == b'-' && b[2..5].iter().all(u8::is_ascii_digit) && b[5] == b'-';
        if pre { s[6..].to_string() } else { s.to_string() }
    };
    for seg in component.split('/') {
        let inst = seg.rsplit_once('@').map_or(seg, |x| x.0);
        let (base, n) = inst.rsplit_once('-')?;
        let n: i64 = n.parse().ok()?;
        let named = |o: &&Value, loose: bool| {
            let name = o["name"].as_str().unwrap_or("");
            let (iname, num) = name.rsplit_once(':').unwrap_or((name, ""));
            num.parse::<i64>().ok() == Some(n) && (iname == base || iname.contains(base) || base.contains(iname) || (loose && core(iname) == core(base)))
        };
        let mut found: Vec<&Value> = occs.iter().filter(|o| o["parent"] == parent).filter(|o| named(o, false)).collect();
        if found.is_empty() {
            found = occs.iter().filter(|o| o["parent"] == parent).filter(|o| named(o, true)).collect();
        }
        if found.len() != 1 {
            if std::env::var_os("SW2SC_TRACE_LEFT").is_some() {
                let names: Vec<&str> = occs.iter().filter(|o| o["parent"] == parent).filter_map(|o| o["name"].as_str()).collect();
                eprintln!("trace-left: {component} | seg {seg} -> {} found among {:?}", found.len(), names);
            }
            return None;
        }
        parent = found[0]["component"].clone();
        path.push(found[0].clone());
    }
    Some(path)
}

/// The placement a joint side holds for a SolidWorks instance (None: the assembly itself): the
/// part's own where it is placed in the assembly, or the subassembly it is in, which moves as one
/// (`id`, `path`, `top`, `transform`). None when the instance isn't in the assembly.
fn side_occurrence(occs: &[Value], renamed: &HashMap<String, Vec<Value>>, component: Option<&str>) -> Option<Value> {
    let Some(c) = component else {
        return Some(json!({"id": 0, "path": [0], "top": 0, "transform": [[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]]}));
    };
    let chain = occurrence_for(occs, c).or_else(|| renamed.get(c).cloned())?;
    let top = &chain[0];
    Some(json!({"id": top["id"], "path": [top["id"]], "top": top["id"], "transform": top["transform"]}))
}

/// Of what a mate's record reads as planes and cylinders, the first two that meet as the mate
/// says (coincident planes in one plane, a distance's that far apart, concentric axes on one
/// line, parallel or perpendicular ones so, an angle's at its angle), sides of two different
/// instances first.
fn meeting_pair(ents: &[Entity], kind: &str, value: Option<f64>) -> Option<(usize, usize)> {
    let meets = |a: &Entity, b: &Entity| -> bool {
        if a.kind != b.kind {
            return false;
        }
        let c = dot(a.dir, b.dir);
        let par = c.abs() > 1.0 - 1e-6;
        let w = [0, 1, 2].map(|k| b.point[k] - a.point[k]);
        match (kind, a.kind) {
            ("Coincident", "plane") => par && dot(w, a.dir).abs() < 1e-3,
            ("Distance", "plane") => par && value.is_none_or(|v| (dot(w, a.dir).abs() - v).abs() < 1e-3),
            ("Parallel", "plane") => par,
            ("Perpendicular", "plane") => c.abs() < 1e-6,
            ("PlanarAngle", "plane") => value.is_some_and(|v| {
                let g = c.clamp(-1.0, 1.0).acos().to_degrees();
                (g - v).abs() < 1e-2 || (180.0 - g - v).abs() < 1e-2
            }),
            ("Concentric", "cylinder") => {
                let along = dot(w, a.dir);
                par && (dot(w, w) - along * along).max(0.0).sqrt() < 1e-3
            }
            _ => false,
        }
    };
    let pairs: Vec<(usize, usize)> = (0..ents.len()).flat_map(|i| (i + 1..ents.len()).map(move |j| (i, j))).filter(|&(i, j)| meets(&ents[i], &ents[j])).collect();
    pairs.iter().find(|&&(i, j)| ents[i].component != ents[j].component).or(pairs.first()).copied()
}

/// The faces of a part component, in its own frame (evaluated alone, once).
fn part_faces(cid: i64, feats: &[Value], next: i64, ev: &mut dyn crate::verify::Evaluator, cache: &mut HashMap<i64, Vec<Value>>, face_time_credit: f64) -> Vec<Value> {
    if cid == 0 {
        return vec![];
    }
    if !cache.contains_key(&cid) {
        if !faces_worth_reading(cid, feats, &*ev, face_time_credit) {
            return vec![];
        }
        let one: Vec<Value> = feats.iter().filter(|f| f["component"] == cid).cloned().collect();
        let d = json!({"format": FORMAT, "name": "part", "units": "mm", "params": [],
                       "components": [{"id": cid, "name": "part", "parent": 0}],
                       "occurrences": [{"id": next + 1, "component": cid, "parent": 0, "name": "part:1",
                                        "transform": [[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]], "grounded": true}],
                       "features": one, "next_id": next + 2});
        cache.insert(cid, ev.faces(&d).and_then(|v| v.as_array().cloned()).unwrap_or_default());
    }
    cache[&cid].clone()
}

/// Whether a part's faces and edges are read: not a part of more STEP than `BIG_PART_BYTES`,
/// nor once the import is `FACES_UNTIL_SECONDS` in (its mates' sides go on frames).
fn faces_worth_reading(cid: i64, feats: &[Value], ev: &dyn crate::verify::Evaluator, face_time_credit: f64) -> bool {
    step_bytes(feats, Some(cid)) <= BIG_PART_BYTES && ev.now() < FACES_UNTIL_SECONDS + face_time_credit
}

/// The edges of a part component, in its own frame (evaluated alone, once).
fn part_edges(cid: i64, feats: &[Value], next: i64, ev: &mut dyn crate::verify::Evaluator, cache: &mut HashMap<i64, Vec<Value>>, face_time_credit: f64) -> Vec<Value> {
    if cid == 0 {
        return vec![];
    }
    if !cache.contains_key(&cid) {
        if !faces_worth_reading(cid, feats, &*ev, face_time_credit) {
            return vec![];
        }
        let one: Vec<Value> = feats.iter().filter(|f| f["component"] == cid).cloned().collect();
        let d = json!({"format": FORMAT, "name": "part", "units": "mm", "params": [],
                       "components": [{"id": cid, "name": "part", "parent": 0}],
                       "occurrences": [{"id": next + 1, "component": cid, "parent": 0, "name": "part:1",
                                        "transform": [[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]], "grounded": true}],
                       "features": one, "next_id": next + 2});
        cache.insert(cid, ev.edges(&d).and_then(|v| v.as_array().cloned()).unwrap_or_default());
    }
    cache[&cid].clone()
}

/// Instances the mates name that the assembly holds under another name (a part renamed or
/// replaced after the mates were made keeps its old name in them): each is the placement among
/// its parent's whose part has a face where most of what its mates name lies, when exactly one
/// has the most and they are at least four in five.
fn renamed_instances(mates: &[crate::mates::Mate], occs: &[Value], feats: &[Value], next: i64, ev: &mut dyn crate::verify::Evaluator, cache: &mut HashMap<i64, Vec<Value>>) -> HashMap<String, Vec<Value>> {
    let mut unknown: Vec<(String, Vec<Entity>)> = Vec::new();
    for e in mates.iter().flat_map(|m| m.entities.iter()) {
        let Some(c) = &e.component else { continue };
        if occurrence_for(occs, c).is_some() {
            continue;
        }
        match unknown.iter_mut().find(|u| &u.0 == c) {
            Some(u) => u.1.push(e.clone()),
            None => unknown.push((c.clone(), vec![e.clone()])),
        }
    }
    // (name, placement chain, share of its faces found, how many)
    let mut picks: Vec<(String, Vec<Value>, f64, usize)> = Vec::new();
    for (c, es) in unknown.iter().take(MAX_RENAMED) {
        let (prefix, parent) = match c.rsplit_once('/') {
            None => (vec![], json!(0)),
            Some((p, _)) => match occurrence_for(occs, p) {
                Some(ch) => {
                    let par = ch.last().unwrap()["component"].clone();
                    (ch, par)
                }
                None => continue,
            },
        };
        let mut scored: Vec<(usize, Vec<Value>)> = Vec::new();
        for o in occs.iter().filter(|o| o["parent"] == parent) {
            let cid = o["component"].as_i64().unwrap_or(0);
            if !feats.iter().any(|f| f["component"] == cid) {
                continue;
            }
            let mut chain = prefix.clone();
            chain.push(o.clone());
            let placed = chain[1..].iter().fold(chain[0]["transform"].clone(), |acc, o| compose(&acc, &o["transform"]));
            let faces = part_faces(cid, feats, next, ev, cache, 0.0);
            let hits = es.iter().filter(|e| face_for(&faces, e, to_local(&placed, e.point, true), to_local(&placed, e.dir, false)).is_some()).count();
            scored.push((hits, chain));
        }
        scored.sort_by_key(|s| std::cmp::Reverse(s.0));
        let need = (es.len() * 4).div_ceil(5).max(1);
        if scored.first().is_some_and(|s| s.0 >= need) && scored.get(1).is_none_or(|s| s.0 < scored[0].0) {
            let (hits, chain) = scored.swap_remove(0);
            picks.push((c.clone(), chain, hits as f64 / es.len() as f64, hits));
        }
    }
    // two names are two instances: a placement goes to the name it fits best, the surest first
    picks.sort_by(|a, b| b.2.total_cmp(&a.2).then(b.3.cmp(&a.3)));
    let mut out = HashMap::new();
    let mut taken: Vec<Value> = Vec::new();
    for (c, chain, share, hits) in picks {
        let id = chain.last().unwrap()["id"].clone();
        if taken.contains(&id) {
            continue;
        }
        if std::env::var_os("SW2SC_TRACE_LEFT").is_some() {
            eprintln!("trace-renamed: {c} -> {} ({hits}, {:.0} %)", chain.last().unwrap()["name"], share * 100.0);
        }
        taken.push(id);
        out.insert(c, chain);
    }
    out
}

/// A placement inside another, in the outer one's parent's frame (both `m[column][row]`).
fn compose(outer: &Value, inner: &Value) -> Value {
    let c = |m: &Value, i: usize, k: usize| m[i][k].as_f64().unwrap_or(if i == k { 1.0 } else { 0.0 });
    let cols: Vec<Value> = (0..4)
        .map(|i| {
            let col: Vec<f64> = (0..4).map(|k| (0..4).map(|j| c(outer, j, k) * c(inner, i, j)).sum()).collect();
            json!(col)
        })
        .collect();
    Value::Array(cols)
}

fn unique_legacy_pair(aa: &[Entity], bb: &[Entity]) -> Option<(Entity, Entity)> {
    // Placement cannot identify which of several distinct faces the reference meant.
    if aa.len() != 1 || bb.len() != 1 { return None; }
    let mut pairs = aa.iter().flat_map(|x| bb.iter().filter_map(move |y| {
        (dot(x.dir, y.dir).abs() > 1.0 - 1e-6 && crate::mates::offset(x, y).abs() < 1e-3)
            .then(|| (x.clone(), y.clone()))
    }));
    let first = pairs.next()?;
    pairs.next().is_none().then_some(first)
}

fn legacy_owner_issue(keys: &[FaceKey], owners: &HashMap<FaceKey, String>,
                      placed: &HashMap<String, Vec<i64>>) -> Option<&'static str> {
    if keys.iter().any(|k| owners.get(k).is_some_and(|p| placed.get(p).map_or(true, |v| v.len() != 1))) {
        Some("the saved external part is absent or has multiple placements")
    } else if keys.iter().any(|k| !owners.contains_key(k)) {
        Some("the saved external part reference could not be resolved safely")
    } else { None }
}

/// Recover planes from older face references using the part's own face tags. Only top-level
/// occurrences with a unique source identity are considered. A coincident pair must also be
/// unique in the saved assembly placement.
fn recover_legacy_planes(sw: &SwFile, mates: &mut [crate::mates::Mate], occs: &[Value], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) {
    let keys: HashSet<_> = mates.iter().filter(|m| m.legacy_planes.len() == 2).flat_map(|m| m.legacy_planes.iter().copied()).collect();
    let circles: HashSet<_> = mates.iter().filter_map(|m| m.legacy_circle_cylinder.map(|(p, _)| { let mut p = p; p.sort(); p })).collect();
    let round_keys: HashSet<_> = mates.iter().filter_map(|m| m.legacy_circle_cylinder).flat_map(|(p, c)| [p[0], p[1], c]).collect();
    if keys.is_empty() && circles.is_empty() { return; }
    let Some(tree) = tree(sw) else { return };
    let Some(root) = tree.models.get(&tree.root) else { return };
    let mut placed: HashMap<String, Vec<i64>> = HashMap::new();
    for inst in &root.instances {
        let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { continue };
        let Some(path) = crate::mates::saved_path(&model.file) else { continue };
        let name = format!("{}:{}", inst.name, inst.number);
        for occ in occs.iter().filter(|o| o["parent"] == 0 && o["name"] == name) {
            if let Some(id) = occ["id"].as_i64() { placed.entry(path.clone()).or_default().push(id); }
        }
    }
    let needed: HashSet<_> = mates.iter().flat_map(|m| m.legacy_owners.values())
        .filter(|path| !placed.contains_key(*path)).cloned().collect();
    if !needed.is_empty() {
        let (mut aliases, mut complete, mut cache) = (HashMap::<String, Vec<i64>>::new(), true, HashMap::new());
        for inst in &root.instances {
            if expired() { complete = false; break; }
            let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { continue };
            let name = format!("{}:{}", inst.name, inst.number);
            let occ: Vec<_> = occs.iter().filter(|o| o["parent"] == 0 && o["name"] == name).collect();
            if occ.is_empty() { continue; }
            let Some(current) = crate::mates::saved_path(&model.file) else { complete = false; continue };
            let old = cache.entry(&inst.model).or_insert_with(|| {
                let Some(part) = open(&model.file) else { complete = false; return None };
                crate::mates::provenance_alias(&part, &current)
            });
            if let Some(old) = old.as_ref().filter(|p| needed.contains(*p)) {
                aliases.entry(old.clone()).or_default().extend(occ.iter().filter_map(|o| o["id"].as_i64()));
            }
        }
        if complete && !expired() {
            for (old, ids) in aliases {
                placed.entry(old).or_insert(ids);
            }
        }
    }
    for m in mates.iter_mut() {
        m.legacy_owner_error = None;
        let mut refs = m.legacy_planes.clone();
        if let Some((pair, cylinder)) = m.legacy_circle_cylinder { refs.extend([pair[0], pair[1], cylinder]); }
        if refs.is_empty() { continue; }
        m.legacy_owner_error = legacy_owner_issue(&refs, &m.legacy_owners, &placed).map(str::to_owned);
    }
    let mut candidates: HashMap<crate::mates::FaceKey, Vec<Entity>> = HashMap::new();
    let mut cylinders: HashMap<FaceKey, Vec<Entity>> = HashMap::new();
    let mut circular_edges: HashMap<[FaceKey; 2], Vec<Entity>> = HashMap::new();
    let mut owners: HashMap<crate::mates::FaceKey, i64> = HashMap::new();
    let mut ambiguous = HashSet::new();
    let mut by_model: HashMap<&str, (HashMap<FaceKey, Vec<([f64; 3], [f64; 3])>>, HashSet<FaceKey>, SavedRounds)> = HashMap::new();
    for inst in &root.instances {
        if expired() { return; }
        let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { continue };
        let name = format!("{}:{}", inst.name, inst.number);
        let found: Vec<_> = occs.iter().filter(|o| o["parent"] == 0 && o["name"] == name).collect();
        if found.len() != 1 { continue; }
        let occ = found[0];
        let oid = occ["id"].as_i64().unwrap_or(-1);
        let (planes, collisions, rounds) = by_model.entry(&inst.model).or_insert_with(|| open(&model.file).map_or_else(
            || (HashMap::new(), HashSet::new(), SavedRounds::default()), |part| {
                let all_keys = keys.union(&round_keys).copied().collect();
                let (p, collisions) = saved_planes(&part, &all_keys, expired);
                let r = if round_keys.is_empty() || expired() { SavedRounds::default() } else { saved_rounds(&part, &round_keys, &circles, expired) };
                (p, collisions, r)
            }));
        if expired() { return; }
        ambiguous.extend(collisions.iter().copied());
        let component = format!("{}-{}@{}", inst.name, inst.number, root.name);
        for (&key, values) in planes.iter() {
            if owners.insert(key, oid).is_some_and(|prev| prev != oid) { ambiguous.insert(key); }
            for &(p, n) in values {
                let t = &occ["transform"];
                let point = to_world(t, p, true);
                let dir = to_world(t, n, false);
                let e = Entity { kind: "plane", component: Some(component.clone()),
                    face: Some(format!("feature:{},face:{}", key.feature, key.local)), point, dir, radius: None };
                candidates.entry(key).or_default().push(e);
            }
        }
        let round_entity = |key: FaceKey, (p, d, r): Round| Entity {
            kind: "cylinder", component: Some(component.clone()), face: Some(format!("feature:{},face:{}", key.feature, key.local)),
            point: to_world(&occ["transform"], p, true), dir: to_world(&occ["transform"], d, false), radius: Some(r),
        };
        for (&key, values) in &rounds.cylinders {
            if owners.insert(key, oid).is_some_and(|prev| prev != oid) { ambiguous.insert(key); }
            cylinders.entry(key).or_default().extend(values.iter().map(|&r| round_entity(key, r)));
        }
        for (&pair, values) in &rounds.circles {
            for key in pair {
                if owners.insert(key, oid).is_some_and(|prev| prev != oid) { ambiguous.insert(key); }
            }
            circular_edges.entry(pair).or_default().extend(values.iter().map(|&r| round_entity(pair[0], r)));
        }
    }
    if expired() { return; }
    let owner_matches = |m: &crate::mates::Mate, key: &FaceKey| {
        m.legacy_owners.get(key).and_then(|p| placed.get(p)).and_then(|v| v.first())
            .is_some_and(|id| owners.get(key) == Some(id))
    };
    for m in mates.iter_mut().filter(|m| m.entities.is_empty() && m.legacy_owner_error.is_none() && m.legacy_planes.len() == 2) {
        let (a, b) = (m.legacy_planes[0], m.legacy_planes[1]);
        if !owner_matches(m, &a) || !owner_matches(m, &b) { continue; }
        if ambiguous.contains(&a) || ambiguous.contains(&b) || owners.get(&a) == owners.get(&b) { continue; }
        let (Some(aa), Some(bb)) = (candidates.get(&a), candidates.get(&b)) else { continue };
        if let Some((x, y)) = unique_legacy_pair(aa, bb) {
            m.entities = vec![x, y];
        }
    }
    for m in mates.iter_mut().filter(|m| m.entities.is_empty() && m.legacy_owner_error.is_none()) {
        let Some((mut pair, key)) = m.legacy_circle_cylinder else { continue };
        if !owner_matches(m, &pair[0]) || !owner_matches(m, &pair[1]) || !owner_matches(m, &key) { continue; }
        pair.sort();
        if pair.iter().any(|k| ambiguous.contains(k)) || ambiguous.contains(&key)
            || owners.get(&pair[0]) != owners.get(&pair[1]) || owners.get(&pair[0]) == owners.get(&key) { continue; }
        let (Some(a), Some(b)) = (circular_edges.get(&pair), cylinders.get(&key)) else { continue };
        let mut matching = a.iter().flat_map(|x| b.iter().filter_map(move |y| {
            let ra = (x.point, x.dir, x.radius?); let rb = (y.point, y.dir, y.radius?);
            coaxial(ra, rb).then(|| (x.clone(), y.clone()))
        }));
        if a.len() != 1 || b.len() != 1 { continue; }
        if let Some(pair) = matching.next() { if matching.next().is_none() { m.entities = vec![pair.0, pair.1]; } }
    }
}

/// Recover a concentric side pair when both face refs are the simple `(feature FID, local face)`
/// form and each selects exactly one saved cylinder in a unique direct occurrence. The ref omits
/// the Parasolid stamp, so this refuses a part with multiple stamps or multiple cylinder matches.
fn recover_explicit_concentric_sides(sw: &SwFile, mates: &mut [crate::mates::Mate], occs: &[Value], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) {
    use crate::parasolid::F;
    let Some(tree) = tree(sw) else { return };
    let Some(root) = tree.models.get(&tree.root) else { return };
    let identity = |face: &str| -> Option<(u32, u32)> {
        let mut fields = face.split(',');
        if fields.next()? != "moFromSktEntSurfIdRep_c" { return None; }
        let feature = fields.next()?.parse().ok()?;
        let local = fields.next()?.parse().ok()?;
        fields.next().is_none().then_some((feature, local))
    };
    let saved_cylinder = |part: &SwFile, face: &str| -> Option<Round> {
        let (feature, local) = identity(face)?;
        let mut stamps = HashSet::new();
        let mut rounds = Vec::new();
        for (_, bytes) in crate::step::parasolid_sources(part) {
            let Ok(ps) = crate::parasolid::read(&bytes) else { continue };
            let mut names = HashMap::new();
            for f in ps.of_type("FACE") {
                let (mut a, mut hops) = (f.p("attributes_groups"), 0);
                while hops < 64 {
                    let Some(attr) = ps.get(a).filter(|n| n.name == "ATTRIBUTE") else { break };
                    hops += 1;
                    let definition = attr.p("definition");
                    let name = names.entry(definition).or_insert_with(|| {
                        let Some(id) = ps.get(definition).and_then(|d| ps.get(d.p("identifier"))) else { return String::new() };
                        match id.get("string") { Some(F::List(v)) => v.iter().map(F::ch).collect(), Some(F::Char(c)) => c.to_string(), _ => String::new() }
                    });
                    if name == "FACE_ID_2001" {
                        let vals: Vec<i64> = attr.get("fields").map_or(&[][..], F::list).iter()
                            .filter_map(|p| ps.get(p.ptr()).filter(|n| n.name == "INT_VALUES"))
                            .flat_map(|n| n.get("values").map_or(&[][..], F::list).iter().map(F::int)).collect();
                        if vals.len() >= 5 && vals[1] == feature as i64 && vals[4] == local as i64 && (0..=u32::MAX as i64).contains(&vals[2]) {
                            stamps.insert(vals[2]);
                            if let Some(surf) = ps.get(f.p("surface")).filter(|s| s.name == "CYLINDER") {
                                if let Some(round) = round_surface(surf.v("pvec"), surf.v("axis"), surf.r("radius")) { rounds.push(round); }
                            }
                        }
                    }
                    a = attr.p("next");
                }
            }
        }
        (stamps.len() == 1 && rounds.len() == 1).then(|| rounds[0])
    };
    for mate in mates.iter_mut().filter(|m| m.kind == "Concentric" && m.side_refs.len() == 2 && m.entities.len() < 2) {
        let before = mate.entities.len();
        if expired() { return; }
        let mut pair = Vec::new();
        for side in &mate.side_refs {
            let root_instances: Vec<_> = root.instances.iter().filter(|i| format!("{}-{}@{}", i.name, i.number, root.name) == side.component).collect();
            if root_instances.len() != 1 || occurrence_for(occs, &side.component).is_none_or(|path| path.len() != 1) { pair.clear(); break; }
            let inst = root_instances[0];
            let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { pair.clear(); break };
            let Some(part) = open(&model.file) else { pair.clear(); break };
            let Some((p, d, r)) = saved_cylinder(&part, &side.face) else { pair.clear(); break };
            let Some(t) = placement(&inst.transform) else { pair.clear(); break };
            pair.push(Entity { kind: "cylinder", component: Some(side.component.clone()), face: Some(side.face.clone()),
                point: to_world(&t, p, true), dir: to_world(&t, d, false), radius: Some(r) });
        }
        if pair.len() != 2 { continue; }
        let (Some(ra), Some(rb)) = (pair[0].radius, pair[1].radius) else { continue };
        if !coaxial((pair[0].point, pair[0].dir, ra), (pair[1].point, pair[1].dir, rb)) { continue; }
        if mate.entities.is_empty() || mate.entities.len() == 1 && mate.entities.iter().all(|e| pair.iter().any(|p| e.component == p.component && e.face == p.face)) {
            mate.entities = pair;
        }
        if std::env::var_os("SW2SC_TRACE_EXPLICIT_MATE").is_some() {
            eprintln!("explicit-mate {} before={} after={}", mate.name, before, mate.entities.len());
        }
    }
}

/// Recover the additional two-field `moSimpleSurfIdRep_c` form. This stays separate from the
/// existing FromSkt resolver so its previously measured recoveries remain unchanged. Because
/// SimpleSurf omits the saved stamp, require exactly one matching saved FACE node, stamp and
/// cylinder per direct occurrence before checking coaxial placement.
fn recover_explicit_simple_concentric_sides(sw: &SwFile, mates: &mut [crate::mates::Mate], occs: &[Value], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) {
    use crate::parasolid::F;
    let Some(tree) = tree(sw) else { return };
    let Some(root) = tree.models.get(&tree.root) else { return };
    let saved_cylinder = |part: &SwFile, face: &str| -> Option<Round> {
        let (feature, local) = explicit_face_identity(face)?;
        let (mut stamps, mut matches) = (HashSet::new(), 0usize);
        let mut rounds = Vec::new();
        for (_, bytes) in crate::step::parasolid_sources(part) {
            if expired() { return None; }
            let Ok(ps) = crate::parasolid::read(&bytes) else { continue };
            let mut names = HashMap::new();
            for f in ps.of_type("FACE") {
                if expired() { return None; }
                let (mut a, mut hops, mut face_stamps) = (f.p("attributes_groups"), 0, HashSet::new());
                while hops < 64 {
                    let Some(attr) = ps.get(a).filter(|n| n.name == "ATTRIBUTE") else { break };
                    hops += 1;
                    let definition = attr.p("definition");
                    let name = names.entry(definition).or_insert_with(|| {
                        let Some(id) = ps.get(definition).and_then(|d| ps.get(d.p("identifier"))) else { return String::new() };
                        match id.get("string") { Some(F::List(v)) => v.iter().map(F::ch).collect(), Some(F::Char(c)) => c.to_string(), _ => String::new() }
                    });
                    if name == "FACE_ID_2001" {
                        let vals: Vec<i64> = attr.get("fields").map_or(&[][..], F::list).iter()
                            .filter_map(|p| ps.get(p.ptr()).filter(|n| n.name == "INT_VALUES"))
                            .flat_map(|n| n.get("values").map_or(&[][..], F::list).iter().map(F::int)).collect();
                        if vals.len() >= 5 && vals[1] == feature as i64 && vals[4] == local as i64
                            && (0..=u32::MAX as i64).contains(&vals[2]) {
                            face_stamps.insert(vals[2]);
                        }
                    }
                    a = attr.p("next");
                }
                if !face_stamps.is_empty() {
                    matches += 1;
                    stamps.extend(face_stamps);
                    if let Some(surf) = ps.get(f.p("surface")).filter(|s| s.name == "CYLINDER") {
                        if let Some(round) = round_surface(surf.v("pvec"), surf.v("axis"), surf.r("radius")) { rounds.push(round); }
                    }
                }
            }
        }
        unique_saved_round(&stamps, matches, &rounds)
    };
    for mate in mates.iter_mut().filter(|m| m.kind == "Concentric" && m.side_refs.len() == 2 && m.entities.len() < 2
        && m.side_refs.iter().any(|s| s.face.starts_with("moSimpleSurfIdRep_c,"))) {
        if expired() { return; }
        let mut pair = Vec::new();
        for side in &mate.side_refs {
            let root_instances: Vec<_> = root.instances.iter().filter(|i| format!("{}-{}@{}", i.name, i.number, root.name) == side.component).collect();
            if root_instances.len() != 1 || occurrence_for(occs, &side.component).is_none_or(|path| path.len() != 1) { pair.clear(); break; }
            let inst = root_instances[0];
            let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { pair.clear(); break };
            let Some(part) = open(&model.file) else { pair.clear(); break };
            let Some((p, d, r)) = saved_cylinder(&part, &side.face) else { pair.clear(); break };
            let Some(t) = placement(&inst.transform) else { pair.clear(); break };
            pair.push(Entity { kind: "cylinder", component: Some(side.component.clone()), face: Some(side.face.clone()),
                point: to_world(&t, p, true), dir: to_world(&t, d, false), radius: Some(r) });
        }
        if pair.len() != 2 { continue; }
        let (Some(ra), Some(rb)) = (pair[0].radius, pair[1].radius) else { continue };
        if !coaxial((pair[0].point, pair[0].dir, ra), (pair[1].point, pair[1].dir, rb)) { continue; }
        if mate.entities.is_empty() || mate.entities.len() == 1 && mate.entities.iter().all(|e| pair.iter().any(|p| e.component == p.component && e.face == p.face)) {
            mate.entities = pair;
        }
    }
}

/// Recover a coincident pair from two direct explicit face references whose saved identity
/// resolves to one planar or cylindrical face in each placed part.
fn recover_explicit_coincident_sides(sw: &SwFile, mates: &mut [crate::mates::Mate], occs: &[Value], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) {
    let Some(tree) = tree(sw) else { return };
    let Some(root) = tree.models.get(&tree.root) else { return };
    let mut cache: HashMap<(String, String), Option<SavedSurface>> = HashMap::new();
    for mate in mates.iter_mut().filter(|m| m.kind == "Coincident" && m.side_refs.len() == 2 && m.entities.len() < 2) {
        if expired() { return; }
        let mut pair = Vec::new();
        for side in &mate.side_refs {
            if explicit_face_identity(&side.face).is_none()
                || occurrence_for(occs, &side.component).is_none_or(|path| path.len() != 1) { pair.clear(); break; }
            let instances: Vec<_> = root.instances.iter().filter(|i| format!("{}-{}@{}", i.name, i.number, root.name) == side.component).collect();
            if instances.len() != 1 { pair.clear(); break; }
            let inst = instances[0];
            let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { pair.clear(); break };
            let key = (format!("{}", inst.model), side.face.clone());
            let saved = if let Some(found) = cache.get(&key) {
                *found
            } else {
                let found = open(&model.file).and_then(|part| saved_explicit_surface(&part, &side.face, expired));
                cache.insert(key, found);
                found
            };
            let Some((kind, point, dir, radius)) = saved else { pair.clear(); break };
            let Some(t) = placement(&inst.transform) else { pair.clear(); break };
            pair.push(Entity { kind, component: Some(side.component.clone()), face: Some(side.face.clone()),
                point: to_world(&t, point, true), dir: to_world(&t, dir, false), radius });
        }
        if pair.len() != 2 { continue; }
        let compatible = mate.entities.is_empty() || mate.entities.len() == 1
            && mate.entities.iter().all(|e| pair.iter().any(|p| p.component == e.component && p.face == e.face));
        if compatible { mate.entities = pair; }
    }
}

/// The source distance between two placed planes, in millimetres, must match the saved mate.
fn distance_planes_match(a: &Entity, b: &Entity, value: f64, tolerance_mm: f64) -> bool {
    let parallel = dot(a.dir, b.dir).abs() > 1.0 - 1e-6;
    let separation = dot([0, 1, 2].map(|k| b.point[k] - a.point[k]), a.dir).abs();
    parallel && (separation - value.abs()).abs() <= tolerance_mm
}

/// Recover Distance sides only from the two ordered saved face/component references. Each face
/// identity must resolve uniquely through the shared saved-surface reader and its full placed
/// occurrence path must be unique. The saved dimension also has to match the placed planes.
fn recover_explicit_distance_sides(sw: &SwFile, mates: &mut [crate::mates::Mate], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) {
    let Some(tree) = tree(sw) else { return };
    let mut cache: HashMap<(String, Option<usize>, String), Option<SavedSurface>> = HashMap::new();
    let mut resolve_side = |component: &str, face: &str| -> Option<Entity> {
        if explicit_face_identity(face).is_none() { return None; }
        let mut model = tree.models.get(&tree.root)?;
        let mut transforms = Vec::new();
        for segment in component.split('/') {
            if expired() { return None; }
            let (occurrence, owner) = segment.rsplit_once('@')?;
            let (name, number) = occurrence.rsplit_once('-')?;
            let number = number.parse::<i64>().ok()?;
            if !owner.eq_ignore_ascii_case(&model.name) { return None; }
            let mut instances = model.instances.iter().filter(|i| i.name == name && i.number == number);
            let instance = instances.next()?;
            if instances.next().is_some() || instance.suppressed { return None; }
            transforms.push(placement(&instance.transform)?);
            model = tree.models.get(&instance.model)?;
        }
        if model.doc_type != "PART" { return None; }
        let key = (model.id.clone(), model.configuration_id, face.to_string());
        let saved = if let Some(found) = cache.get(&key) {
            *found
        } else {
            let found = open(&model.file).and_then(|mut part| {
                if let Some(id) = model.configuration_id {
                    if !crate::step::keep_configuration(&mut part, id) { return None; }
                }
                saved_explicit_surface(&part, face, expired)
            });
            cache.insert(key, found);
            found
        }?;
        let (kind, mut point, mut dir, radius) = saved;
        if kind != "plane" || radius.is_some() { return None; }
        for transform in transforms.iter().rev() {
            point = to_world(transform, point, true);
            dir = to_world(transform, dir, false);
        }
        let length = dot(dir, dir).sqrt();
        if !length.is_finite() || length < 1e-12 { return None; }
        dir = dir.map(|v| v / length);
        Some(Entity { kind: "plane", component: Some(component.to_string()), face: Some(face.to_string()), point, dir, radius: None })
    };
    for mate in mates.iter_mut().filter(|m| m.kind == "Distance" && m.side_refs.len() == 2 && m.entities.len() < 2) {
        if expired() { return; }
        let Some(value) = mate.value.filter(|v| v.is_finite()) else { continue };
        let a = &mate.side_refs[0];
        let Some(a_entity) = resolve_side(&a.component, &a.face) else { continue };
        let b = &mate.side_refs[1];
        let Some(b_entity) = resolve_side(&b.component, &b.face) else { continue };
        if !mate.entities.iter().all(|e| mate.side_refs.iter().any(|s| e.component.as_deref() == Some(s.component.as_str()) && e.face.as_deref() == Some(s.face.as_str()))) { continue; }
        if distance_planes_match(&a_entity, &b_entity, value, 0.001) {
            mate.entities = vec![a_entity, b_entity];
        }
    }
}

/// Adds the assembly's own mates as SolidCraft joints, each side on the face its geometry
/// names (in the part's frame); the values a mate keeps (a distance, an angle) become
/// parameters named after it (`Distance1_D1`). Returns how many were taken and the mates left
/// out, with why.
pub fn add_joints(sw: &SwFile, design: &mut Value, ev: &mut dyn crate::verify::Evaluator, open: &mut dyn FnMut(&str) -> Option<SwFile>) -> (usize, Vec<(String, String)>) {
    joints(sw, design, ev, open, false, true)
}

/// As `add_joints`, with every side a frame on its placement and the check on the stand-in
/// alone: for a design whose parts' solids aren't in it (they are in files of their own).
pub fn add_joints_on_frames(sw: &SwFile, design: &mut Value, ev: &mut dyn crate::verify::Evaluator, open: &mut dyn FnMut(&str) -> Option<SwFile>) -> (usize, Vec<(String, String)>) {
    joints(sw, design, ev, open, true, true)
}

fn joints(sw: &SwFile, design: &mut Value, ev: &mut dyn crate::verify::Evaluator, open: &mut dyn FnMut(&str) -> Option<SwFile>, frames: bool, simple_sides: bool) -> (usize, Vec<(String, String)>) {
    let mut mates = crate::mates::read(sw);
    // (the searches for joints that move parts stop here: what they haven't checked then is left
    // out, or kept on frames)
    let mut t_end = ev.now() + JOINT_CHECK_SECONDS;
    let occs = design["occurrences"].as_array().cloned().unwrap_or_default();
    recover_legacy_planes(sw, &mut mates, &occs, open, &|| ev.now() >= t_end);
    recover_explicit_concentric_sides(sw, &mut mates, &occs, open, &|| ev.now() >= t_end);
    recover_explicit_coincident_sides(sw, &mut mates, &occs, open, &|| ev.now() >= t_end);
    if simple_sides {
        recover_explicit_simple_concentric_sides(sw, &mut mates, &occs, open, &|| ev.now() >= t_end);
    }
    recover_explicit_distance_sides(sw, &mut mates, open, &|| ev.now() >= t_end);
    let feats = design["features"].as_array().cloned().unwrap_or_default();
    let mut next = design["next_id"].as_i64().unwrap_or(1);
    let mut faces_of: HashMap<i64, Vec<Value>> = HashMap::new();
    let mut edges_of: HashMap<i64, Vec<Value>> = HashMap::new();
    let renamed = if frames { HashMap::new() } else { renamed_instances(&mates, &occs, &feats, next, ev, &mut faces_of) };
    let parallel_recovery_started = ev.now();
    let strict_tree = tree(sw);
    let parallel_t_end = ev.now() + 60.0;
    let explicit_parallel_names = strict_tree.as_ref().map_or_else(HashSet::new, |tree| {
        recover_explicit_parallel_sides(tree, &mut mates, &occs, open, &|| ev.now() >= parallel_t_end)
    });
    // Keep the pre-existing mates' face window and check order intact; check recovered parallels after them.
    let face_time_credit = (ev.now() - parallel_recovery_started).max(0.0);
    if !explicit_parallel_names.is_empty() {
        mates.sort_by_key(|m| explicit_parallel_names.contains(&m.name));
        t_end += face_time_credit + 60.0;
    }
    let (mut joints, mut params, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    let mut pjoints: Vec<Value> = Vec::new();
    // the top-level placements each joint holds (a subassembly moves as a whole)
    let mut jtops: Vec<[i64; 2]> = Vec::new();
    for m in &mates {
        if let Some(why) = m.legacy_owner_error.as_ref().filter(|_| m.entities.is_empty()) {
            skipped.push((m.name.clone(), why.clone()));
            continue;
        }
        let kind = m.kind.as_str();
        // a mate with one side read: for coincident and parallel planes and concentric axes the
        // other side lies in the same plane or on the same axis (parallel: any plane that way), on
        // the other instance the mate names
        let mut ents = m.entities.clone();
        // more than two read (data that reads as a plane or cylinder by chance among them): the
        // two that meet as the mate says
        if ents.len() > 2 {
            if let Some((i, j)) = meeting_pair(&ents, kind, m.value) {
                ents = vec![ents[i].clone(), ents[j].clone()];
            } else {
                // (none: what follows a side on the same face of the same instance is that data)
                let mut kept: Vec<Entity> = Vec::new();
                for e in ents {
                    if !kept.iter().any(|k| k.component == e.component && k.face == e.face) {
                        kept.push(e);
                    }
                }
                ents = kept;
            }
        }
        if kind == "Coincident" && m.side_refs.len() == 2
            && m.side_refs.iter().all(|s| explicit_face_identity(&s.face).is_some()) && ents.len() < 2 {
            skipped.push((m.name.clone(), "both explicit coincident sides must resolve uniquely".into()));
            continue;
        }
        // (a distance's other side: the plane that far off, on whichever side meets a face of
        // the other part; the alternatives are tried where the side is placed)
        let mut alt: Vec<Entity> = Vec::new();
        if ents.len() == 1 && kind == "Distance" && ents[0].kind == "plane" {
            if let Some(v) = m.value {
                let others: Vec<&String> = m.instances.iter().filter(|i| Some(i.as_str()) != ents[0].component.as_deref()).collect();
                if others.len() <= 1 {
                    for s in [1.0, -1.0] {
                        let mut e = ents[0].clone();
                        e.component = others.first().map(|o| (*o).clone());
                        e.face = Some("(distance)".into());
                        e.point = [0, 1, 2].map(|k| ents[0].point[k] + s * v * ents[0].dir[k]);
                        alt.push(e);
                    }
                    ents.push(alt[0].clone());
                }
            }
        }
        if ents.len() == 1 && matches!((kind, ents[0].kind), ("Coincident" | "Parallel", "plane") | ("Concentric", "cylinder")) {
            let others: Vec<&String> = m.instances.iter().filter(|i| Some(i.as_str()) != ents[0].component.as_deref()).collect();
            // (no other instance named: the assembly's own plane or axis)
            if others.len() <= 1 {
                let mut e = ents[0].clone();
                e.component = others.first().map(|o| (*o).clone());
                e.face = None;
                ents.push(e);
            }
        }
        // a slot: the pin (a cylinder) turns about its axis and slides along the slot (the plane
        // of its wall, across the axis): a pin-slot joint whose frames lie on the pin's axis, x
        // along the slot, on the part with the slot (a) and the part with the pin (b)
        if kind == "Slot" {
            // the slot is its flat wall (the slot runs along it, across the pin), or its round end
            // (a cylinder about the pin's axis: the slot runs from it to the pin; SolidWorks lists
            // the pin first there)
            let slot = match ents.as_slice() {
                [p, w] if p.kind == "cylinder" && w.kind == "plane" => Some((p, w, cross(p.dir, w.dir))),
                [w, p] if p.kind == "cylinder" && w.kind == "plane" => Some((p, w, cross(p.dir, w.dir))),
                [p, e] if p.kind == "cylinder" && e.kind == "cylinder" && dot(p.dir, e.dir).abs() > 1.0 - 1e-6 => {
                    let w = [0, 1, 2].map(|k| e.point[k] - p.point[k]);
                    let along = dot(w, p.dir);
                    Some((p, e, [0, 1, 2].map(|k| w[k] - along * p.dir[k])))
                }
                _ => None,
            };
            let Some((pin, wall, x)) = slot else {
                skipped.push((m.name.clone(), "its sides aren't read (a slot is taken from a pin and the slot's wall or end)".into()));
                continue;
            };
            let l = dot(x, x).sqrt();
            if (wall.kind == "plane" && dot(pin.dir, wall.dir).abs() > 1e-3) || l < 1e-2 {
                let why = if l < 1e-2 { "the pin sits in the slot's end, so the way the slot runs isn't saved" } else { "its saved sides don't meet as the mate says (left over or not solved)" };
                skipped.push((m.name.clone(), why.into()));
                continue;
            }
            let (Some(oa), Some(ob)) = (side_occurrence(&occs, &renamed, wall.component.as_deref()), side_occurrence(&occs, &renamed, pin.component.as_deref())) else {
                skipped.push((m.name.clone(), "left over: it names an instance the assembly no longer holds".into()));
                continue;
            };
            if oa["top"] == ob["top"] {
                skipped.push((m.name.clone(), "both its sides are in one subassembly, which stays rigid".into()));
                continue;
            }
            let z = pin.dir;
            let x = x.map(|v| v / l);
            let frame = |o: &Value| {
                let t = &o["transform"];
                let mut side = json!({"occurrence": o["id"], "snap": {"type": "frame", "origin": to_local(t, pin.point, true), "z": to_local(t, z, false), "x": to_local(t, x, false)}});
                if o["path"].as_array().is_some_and(|p| p.len() > 1) {
                    side["path"] = o["path"].clone();
                }
                side
            };
            // (a slot whose place along it is held, by a distance or a share of its length,
            // keeps its dimension: the slide stays where it is)
            let slide = if m.value.is_some() { json!([0.0, 0.0]) } else { Value::Null };
            let j = json!({"id": next, "name": m.name, "kind": "pin_slot", "a": frame(&oa), "b": frame(&ob), "flip": true,
                           "values": [0.0, 0.0], "limits": [Value::Null, slide], "offset": 0.0, "offset_xy": [0.0, 0.0], "angle": 0.0});
            pjoints.push(j.clone());
            joints.push(j);
            next += 1;
            jtops.push([oa["top"].as_i64().unwrap_or(0), ob["top"].as_i64().unwrap_or(0)]);
            continue;
        }
        // a lock: the two placements it names held together where they are (a rigid joint, b's
        // frame its own origin, a's the same place in a's frame)
        if kind == "Lock" {
            let names: Vec<&String> = m.instances.iter().filter(|i| occurrence_for(&occs, i).or_else(|| renamed.get(*i).cloned()).is_some()).collect();
            let sides: Vec<Value> = names.iter().filter_map(|i| side_occurrence(&occs, &renamed, Some(i))).collect();
            let mut tops: Vec<Value> = Vec::new();
            for s in &sides {
                if !tops.iter().any(|t| t["top"] == s["top"]) {
                    tops.push(s.clone());
                }
            }
            if tops.len() != 2 {
                skipped.push((m.name.clone(), "its two sides aren't found (left over, or both in one subassembly)".into()));
                continue;
            }
            let (oa, ob) = (&tops[0], &tops[1]);
            let tb = &ob["transform"];
            let (o, z, x) = (to_world(tb, [0.0; 3], true), to_world(tb, [0.0, 0.0, 1.0], false), to_world(tb, [1.0, 0.0, 0.0], false));
            let ta = &oa["transform"];
            let j = json!({"id": next, "name": m.name, "kind": "rigid", "flip": true, "values": [], "limits": [], "offset": 0.0, "offset_xy": [0.0, 0.0], "angle": 0.0,
                           "a": {"occurrence": oa["id"], "snap": {"type": "frame", "origin": to_local(ta, o, true), "z": to_local(ta, z, false), "x": to_local(ta, x, false)}},
                           "b": {"occurrence": ob["id"], "snap": {"type": "frame", "origin": [0.0, 0.0, 0.0], "z": [0.0, 0.0, 1.0], "x": [1.0, 0.0, 0.0]}}});
            pjoints.push(j.clone());
            joints.push(j);
            next += 1;
            jtops.push([oa["top"].as_i64().unwrap_or(0), ob["top"].as_i64().unwrap_or(0)]);
            continue;
        }
        // a cylinder's axis at a distance from a plane (coincident: on it; tangent: its radius
        // off): a line-on-plane relation, the plane first
        let axis_on_plane = ents.len() == 2 && matches!(kind, "Distance" | "Coincident" | "Tangent") && {
            let k: Vec<&str> = ents.iter().map(|e| e.kind).collect();
            k == ["plane", "cylinder"] || k == ["cylinder", "plane"]
        };
        if axis_on_plane && ents[0].kind == "cylinder" {
            ents.swap(0, 1);
        }
        let (constraint, jkind, n) = match (kind, ents.first().map(|e| e.kind)) {
            _ if axis_on_plane => (if kind == "Distance" { "distance" } else { "" }, "line_on_plane", 4),
            ("Coincident", Some("plane")) => ("", "planar", 3),
            ("Coincident", Some("cylinder")) => ("concentric", "cylindrical", 2),
            ("Distance", Some("plane")) => ("distance", "planar", 3),
            ("Parallel", Some("plane")) => ("parallel", "parallel", 4),
            ("Concentric", Some("cylinder")) => ("concentric", "cylindrical", 2),
            ("PlanarAngle", Some("plane")) => ("angle", "angle", 5),
            ("Perpendicular", Some("plane")) => ("perpendicular", "perpendicular", 5),
            _ => {
                skipped.push((m.name.clone(), format!("{kind} mates aren't taken yet")));
                continue;
            }
        };
        if ents.len() != 2 || (!axis_on_plane && ents.iter().any(|e| e.kind != ents[0].kind)) {
            skipped.push((m.name.clone(), "its sides aren't read".into()));
            continue;
        }
        // the mate as SolidWorks solved it: its two sides where the assembly has them (a mate left
        // over from an earlier state, or not solved, would pull the parts elsewhere)
        let (a0, b0) = (&ents[0], &ents[1]);
        let par = dot(a0.dir, b0.dir).abs() > 1.0 - 1e-6;
        let explicit_coincident = kind == "Coincident" && m.side_refs.len() == 2
            && m.side_refs.iter().all(|s| explicit_face_identity(&s.face).is_some());
        let holds = match kind {
            "Coincident" if explicit_coincident => explicit_coincident_holds(a0, b0, axis_on_plane),
            // (the axis along the plane, on it, its radius or the distance off)
            _ if axis_on_plane => {
                let off = dot([0, 1, 2].map(|k| b0.point[k] - a0.point[k]), a0.dir).abs();
                dot(a0.dir, b0.dir).abs() < 1e-6
                    && match kind {
                        "Coincident" => off < 1e-3,
                        "Tangent" => b0.radius.is_some_and(|r| (off - r).abs() < 1e-3),
                        _ => true,
                    }
            }
            "Coincident" if a0.kind == "cylinder" && b0.kind == "cylinder" => {
                a0.radius.zip(b0.radius).is_some_and(|(r, s)| coaxial((a0.point, a0.dir, r), (b0.point, b0.dir, s)))
            }
            "Coincident" => par && crate::mates::offset(a0, b0).abs() < 1e-3,
            "Concentric" => {
                let w = [b0.point[0] - a0.point[0], b0.point[1] - a0.point[1], b0.point[2] - a0.point[2]];
                let along = dot(w, a0.dir);
                par && (dot(w, w) - along * along).max(0.0).sqrt() < 1e-3
            }
            "Perpendicular" => dot(a0.dir, b0.dir).abs() < 1e-6,
            // (an angle: the one between the planes, or its supplement, as the mate keeps it)
            "PlanarAngle" => m.value.is_none_or(|v| {
                let g = dot(a0.dir, b0.dir).clamp(-1.0, 1.0).acos().to_degrees();
                (g - v).abs() < 1e-2 || (180.0 - g - v).abs() < 1e-2
            }),
            _ => par,
        };
        if !holds {
            skipped.push((m.name.clone(), "its saved sides don't meet as the mate says (left over or not solved)".into()));
            continue;
        }
        let mut sides = Vec::new();
        let mut why: Option<String> = None;
        for e in &ents {
            // a side that names no instance is the assembly's own (one of its planes): the root
            let root = json!({"id": 0, "component": 0, "transform": [[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]]});
            let Some(chain) = (match e.component.as_deref() {
                Some(c) if explicit_parallel_names.contains(&m.name) => strict_tree.as_ref().and_then(|tree| strict_occurrence_chain(tree, &occs, c).map(|(chain, _)| chain)),
                Some(c) => occurrence_for(&occs, c).or_else(|| renamed.get(c).cloned()),
                None => Some(vec![root]),
            }) else {
                why = Some("left over: it names an instance the assembly no longer holds".to_string());
                break;
            };
            // a part inside a subassembly: the joint holds the subassembly, which moves as one, as
            // SolidWorks keeps a subassembly rigid; the side is a frame on the subassembly where the
            // mate's plane or axis lies (in its frame), at any depth and however often it is placed
            if chain.len() > 1 {
                let top = &chain[0];
                let t = &top["transform"];
                let o = json!({"id": top["id"], "path": [top["id"]], "top": top["id"], "transform": t});
                sides.push((o, json!({}), to_local(t, e.point, true), to_local(t, e.dir, false), Some(json!({"frame": true}))));
                continue;
            }
            // the part's placement in the assembly: its own inside each subassembly's above it
            let leaf = chain.last().unwrap();
            let placed = chain[1..].iter().fold(chain[0]["transform"].clone(), |acc, o| compose(&acc, &o["transform"]));
            let o = json!({"id": leaf["id"], "path": chain.iter().map(|o| o["id"].clone()).collect::<Vec<_>>(), "top": chain[0]["id"], "transform": placed});
            let cid = leaf["component"].as_i64().unwrap_or(0);
            let t = &o["transform"];
            let (p, d) = (to_local(t, e.point, true), to_local(t, e.dir, false));
            let faces = if frames { vec![] } else { part_faces(cid, &feats, next, ev, &mut faces_of, face_time_credit) };
            let faces = &faces;
            if std::env::var_os("SW2SC_TRACE_MATES").is_some() && face_for(faces, e, p, d).is_none() {
                let near: Vec<String> = faces
                    .iter()
                    .filter_map(|g| {
                        let (c, n) = (v3(&g["centroid"])?, v3(&g["plane_normal"]).unwrap_or([0.0; 3]));
                        Some(format!("{} n=({:.3},{:.3},{:.3}) off={:.3} cyl={}", g["name"], n[0], n[1], n[2], dot([c[0] - p[0], c[1] - p[1], c[2] - p[2]], d), !g["cylinder"].is_null()))
                    })
                    .filter(|s| !s.contains("off=-0.000") || true)
                    .take(40)
                    .collect();
                eprintln!("trace: {} side {:?} {} p=({:.3},{:.3},{:.3}) d=({:.3},{:.3},{:.3}) r={:?}\n    {}", m.name, e.component, e.kind, p[0], p[1], p[2], d[0], d[1], d[2], e.radius, near.join("\n    "));
            }
            // a reference plane or axis (the mate names no face of the part), or a face not found
            // in the part as it is now: the side is a frame on the part where the mate's plane or
            // axis lies, as the mate keeps it
            // (a distance's inferred side: the alternative that meets a face of the part)
            let (e, p, d) = match alt.iter().find(|x| cid != 0 && face_for(faces, x, to_local(t, x.point, true), d).is_some()).filter(|_| std::ptr::eq(e, &ents[1])) {
                Some(x) => (x, to_local(t, x.point, true), d),
                None => (e, p, d),
            };
            let Some(f) = (if e.face.is_some() && cid != 0 { face_for(faces, e, p, d) } else { None }) else {
                sides.push((o.clone(), json!({}), p, d, Some(json!({"frame": true}))));
                continue;
            };
            // the joint's frame on this side, in the part's frame: a face's origin is its centre
            // and its z its normal; a cylinder's origin is its axis at the end face it names
            // (the plane across its axis at its origin), its z that face's normal
            let side = if e.kind == "plane" {
                // (the centre of what its outer boundary encloses: SolidCraft's, holes or not)
                let edges = part_edges(cid, &feats, next, ev, &mut edges_of, face_time_credit);
                let centre = outer_centre(&f, &edges).or_else(|| v3(&f["centroid"]));
                centre.zip(v3(&f["plane_normal"])).map(|(o, z)| (o, z, None))
            } else {
                // (the cylinder's origin is at one of its ends, its axis pointing in: the end's
                // outward normal is the axis reversed; a pick on the wall right by that end names
                // the end where no flat face meets it, a chamfer's cone say)
                let (o, a, r) = (v3(&f["cylinder"]["origin"]), v3(&f["cylinder"]["axis"]), f["cylinder"]["radius"].as_f64());
                o.zip(a).zip(r).map(|((o, a), r)| {
                    let end = faces.iter().filter_map(|g| {
                        let (c, n) = (v3(&g["centroid"])?, v3(&g["plane_normal"])?);
                        let w = [c[0] - o[0], c[1] - o[1], c[2] - o[2]];
                        (dot(n, a).abs() > 1.0 - 1e-6 && dot(w, a).abs() < 1e-3).then(|| (dot(w, w), g["name"].clone()))
                    }).min_by(|x, y| x.0.total_cmp(&y.0)).map(|x| x.1);
                    let u = across(a);
                    let pick = [0, 1, 2].map(|k| o[k] + r * u[k] + 0.01 * a[k]);
                    (o, a.map(|v| -v), Some(json!({"end": end, "pick": pick})))
                })
            };
            let Some((origin, z, end)) = side else { break };
            if std::env::var_os("SW2SC_TRACE_CHECK").is_some() {
                eprintln!("trace-face: {} {} {} exact={} area={}", m.name, e.kind, f["name"], f["exact"], f["area"]);
            }
            sides.push((o.clone(), f, origin, z, end));
        }
        if sides.len() != 2 {
            skipped.push((m.name.clone(), why.unwrap_or_else(|| "no face found for a side".into())));
            continue;
        }
        // both sides on one placement (two parts of one subassembly, which stays rigid): a joint
        // of a placement with itself, which SolidCraft won't keep
        if sides[0].0["top"] == sides[1].0["top"] {
            skipped.push((m.name.clone(), "both its sides are in one subassembly, which stays rigid".into()));
            continue;
        }
        let (a, b) = (&ents[0], &ents[1]);
        // the frames in the assembly: a's x any direction across its z, b's x the same in the
        // world, so the joint's turn is nought
        let (ta, tb) = (&sides[0].0["transform"], &sides[1].0["transform"]);
        let (oa, za, ob, zb) = (to_world(ta, sides[0].2, true), to_world(ta, sides[0].3, false), to_world(tb, sides[1].2, true), to_world(tb, sides[1].3, false));
        let xa = across(za);
        let ya = cross(za, xa);
        let dd = [ob[0] - oa[0], ob[1] - oa[1], ob[2] - oa[2]];
        let mut flip = dot(za, zb) > 0.0;
        // An angle (perpendicular: one of 90 degrees) leaves b's z tilted from a's by the angle,
        // from facing it (with flip, from along it) towards a's y, then turned about a's z by
        // `turn`, then b about its own z by `spin`. b's x is a's x turned by `turn`, so the spin
        // is nought.
        let (mut xb, mut tilt, mut turn) = (xa, 0.0f64, 0.0f64);
        if matches!(jkind, "angle" | "perpendicular") {
            let c = dot(za, zb);
            flip = jkind == "angle" && c > 0.0;
            tilt = c.abs().clamp(0.0, 1.0).acos();
            if tilt > 1e-9 {
                let s = if flip { -1.0 } else { 1.0 };
                turn = (-s * dot(zb, xa)).atan2(s * dot(zb, ya));
            }
            xb = [0, 1, 2].map(|k| turn.cos() * xa[k] + turn.sin() * ya[k]);
        }
        // A line on a plane leaves b's z (the axis) along a's x turned about a's z by `turn`, b's
        // x along a's z, then b spun about its own z by `spin`: b's x is a's z, so the spin is
        // nought; the axis is `offset` off the plane.
        if jkind == "line_on_plane" {
            flip = false;
            turn = dot(zb, ya).atan2(dot(zb, xa));
            xb = za;
        }
        let (xa_l, xb_l) = (to_local(ta, xa, false), to_local(tb, xb, false));
        let constraint = if constraint.is_empty() { if crate::mates::aligned(a, b) { "flush" } else { "mate" } } else { constraint };
        let snap = |s: &(Value, Value, [f64; 3], [f64; 3], Option<Value>), x: [f64; 3]| {
            let mut sn = json!({"face": s.1["name"], "pick": s.1["point"], "type": "face_center", "x": x});
            if s.4.as_ref().is_some_and(|c| c["frame"] == true) {
                sn = json!({"type": "frame", "origin": s.2, "z": s.3, "x": x});
            } else if let Some(c) = &s.4 {
                sn["type"] = json!("circle_center");
                sn["pick"] = c["pick"].clone();
                if !c["end"].is_null() {
                    sn["end"] = c["end"].clone();
                }
            }
            let mut side = json!({"occurrence": s.0["id"], "snap": sn});
            if s.0["path"].as_array().is_some_and(|p| p.len() > 1) {
                side["path"] = s.0["path"].clone();
            }
            side
        };
        let (along, values) = match jkind {
            "planar" => (dot(dd, za), json!([dot(dd, xa), dot(dd, ya), 0.0])),
            "parallel" => (0.0, json!([dot(dd, xa), dot(dd, ya), dot(dd, za), 0.0])),
            "angle" | "perpendicular" => (0.0, json!([dot(dd, xa), dot(dd, ya), dot(dd, za), turn, 0.0])),
            "line_on_plane" => (dot(dd, za), json!([dot(dd, xa), dot(dd, ya), turn, 0.0])),
            _ => (0.0, json!([0.0, dot(dd, za)])),
        };
        let mut j = json!({"id": next, "name": m.name, "kind": jkind, "constraint": constraint,
                           "a": snap(&sides[0], xa_l), "b": snap(&sides[1], xb_l), "angle": if jkind == "angle" { tilt } else { 0.0 }, "offset": along,
                           "offset_xy": [0.0, 0.0], "limits": vec![Value::Null; n], "values": values});
        if jkind == "line_on_plane" {
            j.as_object_mut().map(|o| o.remove("constraint"));
        }
        next += 1;
        if flip {
            j["flip"] = json!(true);
        }
        if constraint == "distance" {
            let pname = format!("{}_D1", m.name.replace(|c: char| !c.is_alphanumeric(), "_"));
            params.push(json!({"name": pname, "expr": format!("{} mm", (along.abs() * 1e6).round() / 1e6), "unit": "mm", "model": false}));
            j["exprs"] = json!({"offset": if along < 0.0 { format!("-{pname}") } else { pname }});
        }
        if jkind == "angle" {
            let pname = format!("{}_D1", m.name.replace(|c: char| !c.is_alphanumeric(), "_"));
            params.push(json!({"name": pname, "expr": format!("{} deg", (tilt.to_degrees() * 1e6).round() / 1e6), "unit": "deg", "model": false}));
            j["exprs"] = json!({"angle": pname});
        }
        jtops.push([sides[0].0["top"].as_i64().unwrap_or(0), sides[1].0["top"].as_i64().unwrap_or(0)]);
        // (the same joint on the stand-in the check uses: its sides frames where the faces'
        // centres and normals are)
        let mut pj = j.clone();
        for (k, s, x) in [("a", &sides[0], xa_l), ("b", &sides[1], xb_l)] {
            pj[k]["snap"] = json!({"type": "frame", "origin": s.2, "z": s.3, "x": x});
        }
        // Host staging can report the original placements without solving the joints.
        // In that case use the source-derived frames, whose positions and axes we know,
        // instead of unverified face references that may resolve to different geometry.
        joints.push(joint_for_check(j, &pj, ev.verifies_joint_motion()));
        pjoints.push(pj);
    }
    let mut taken = 0;
    if !joints.is_empty() {
        // the joints hold the parts they join (in the format that keeps joints as SolidCraft
        // saves them): those come loose, but the first placement (as SolidWorks' first part,
        // fixed) and every part no joint holds stay grounded
        let first = occs.iter().find(|o| o["parent"] == 0).and_then(|o| o["id"].as_i64());
        // (a design too large to evaluate whole, or whose rebuild before and after the joints
        // won't be done in time, is checked on the stand-in alone, below)
        let est = rebuild_seconds(step_bytes(&feats, None));
        let large = frames || too_large(design) || ev.now() + 2.0 * est > LAST_CHECK_SECONDS;
        let t0 = ev.now();
        let before = if large { None } else { ev.evaluate(design) };
        // what a check of the whole design costs, and whether there's time left for one
        let cost = ev.now() - t0;
        let slow = cost > SLOW_EVAL_SECONDS;
        if std::env::var_os("SW2SC_TRACE_CHECK").is_some() {
            eprintln!("trace-check: at {:.0} s, rebuild about {est:.0} s, large {large}, before took {cost:.0} s", t0);
        }
        let room = |ev: &dyn crate::verify::Evaluator| ev.now() + cost < LAST_CHECK_SECONDS;
        let mut base = design.clone();
        if base["format"].as_str().is_some_and(|f| f < "solidcraft/74") {
            base["format"] = json!("solidcraft/74");
        }
        let mut ps = base["params"].as_array().cloned().unwrap_or_default();
        ps.extend(params);
        base["params"] = Value::Array(ps);
        base["next_id"] = json!(next);
        let build = |base: &Value, js: &[Value], set: &[usize]| -> Value {
            let mut d = base.clone();
            d["assembly"] = json!({"joints": set.iter().map(|&i| js[i].clone()).collect::<Vec<_>>()});
            let held: std::collections::HashSet<i64> = set.iter().flat_map(|&i| jtops[i]).collect();
            if let Some(os) = d["occurrences"].as_array_mut() {
                for o in os.iter_mut() {
                    let id = o["id"].as_i64();
                    if id != first && id.is_some_and(|i| held.contains(&i)) {
                        o["grounded"] = json!(false);
                    }
                }
            }
            d
        };
        // the check: every part where SolidWorks placed it (each body's centre of mass, and the
        // box of all of them, as before)
        let near = |a: Option<[f64; 3]>, b: Option<[f64; 3]>| match (a, b) {
            (Some(a), Some(b)) => (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3),
            (None, None) => true,
            _ => false,
        };
        let held = |a: &crate::verify::Eval, b: &crate::verify::Eval| {
            a.errors.is_empty() && near(a.lo, b.lo) && near(a.hi, b.hi) && near(a.com, b.com) && a.coms.len() == b.coms.len() && a.coms.iter().zip(&b.coms).all(|(x, y)| near(*x, *y))
                && a.boxes.len() == b.boxes.len() && a.boxes.iter().zip(&b.boxes).all(|(x, y)| match (x, y) { (Some(x), Some(y)) => (0..6).all(|k| (x[k] - y[k]).abs() < 1e-3), (None, None) => true, _ => false })
        };
        let all: Vec<usize> = (0..joints.len()).collect();
        // (a slow design goes to the stand-in at once: its kept joints take one check whole)
        let full_ok = !large && !slow && room(&*ev) && { before.as_ref().zip(ev.evaluate(&build(&base, &joints, &all)).as_ref()).is_some_and(|(b, a)| held(a, b)) };
        let good: Vec<usize> = if full_ok {
            all
        } else {
            // The joints that would move a part, found by halves on a stand-in first: each part
            // a few small cubes, each joint's sides frames where its faces' are, so that a check
            // takes no rebuild of the parts. The joints kept there are checked on the design.
            let proxy = proxy_design(&base, next);
            let pbefore = ev.evaluate(&build(&proxy, &pjoints, &[]));
            let trace = std::env::var_os("SW2SC_TRACE_CHECK").is_some();
            if trace {
                eprintln!("trace-check: stand-in {:?}", pbefore.as_ref().map(|p| (p.errors.clone(), p.coms.len())));
                if let Ok(p) = std::env::var("SW2SC_TRACE_CHECK") {
                    let _ = std::fs::write(&p, serde_json::to_string(&build(&proxy, &pjoints, &all)).unwrap_or_default());
                    let _ = std::fs::write(format!("{p}.joints.json"), serde_json::to_string_pretty(&json!({"faces": joints, "frames": pjoints})).unwrap_or_default());
                }
            }
            // (a stand-in SolidCraft doesn't evaluate, or whose parts come out with errors)
            let proxy_ok = pbefore.as_ref().is_some_and(|p| p.errors.is_empty() && !p.coms.is_empty());
            let proxy_why = match &pbefore {
                None => "not checked: the stand-in the joints are checked on wasn't evaluated".to_string(),
                Some(p) => format!("not checked: the stand-in the joints are checked on has errors ({})", p.errors.first().map_or("no bodies".to_string(), |e| e.chars().take(160).collect())),
            };
            let mut found = None;
            if let Some(pb) = pbefore.filter(|p| p.errors.is_empty() && !p.coms.is_empty()) {
                // (the stand-in's checks are quick: a minute of them at least, where the reading
                // of the parts' faces took the joints' time, within the plugin's ten minutes)
                let tp_end = t_end.max(ev.now() + 60.0).min(LAST_CHECK_SECONDS + 60.0);
                let (g, moving, unchecked) = culprits(&all, MAX_PROXY_CHECKS, &mut |set| (ev.now() < tp_end).then(|| ev.evaluate(&build(&proxy, &pjoints, set)).is_some_and(|a| held(&a, &pb))));
                // (where the time ran out, the joints checked so far are still kept: the rest
                // are left out as not checked)
                let whole = !large && room(&*ev);
                let confirmed = whole && !g.is_empty() && before.as_ref().zip(ev.evaluate(&build(&base, &joints, &g)).as_ref()).is_some_and(|(b, a)| held(a, b));
                if trace {
                    eprintln!("trace-check: stand-in kept {} of {}, moving {}, unchecked {}, confirmed {confirmed}", g.len(), all.len(), moving.len(), unchecked.len());
                }
                if !whole {
                    // too large to check where its faces resolve, or no time left for a check of
                    // the whole design: every joint on frames, where the stand-in has checked
                    // them (the parts' frames are the design's)
                    joints = pjoints.clone();
                    found = Some((g, moving, unchecked));
                } else if confirmed {
                    found = Some((g, moving, unchecked));
                } else if !g.is_empty() {
                    // The joints hold the parts on the stand-in but not on the design: some faces
                    // the joints snap to resolve elsewhere than their centres and normals as read
                    // here. Those joints keep their place on frames instead: the ones whose faces
                    // hold are found by halves (the rest, unchecked, take frames too).
                    let mixed = |faced: &[usize]| -> Vec<Value> { (0..joints.len()).map(|i| if faced.contains(&i) { joints[i].clone() } else { pjoints[i].clone() }).collect() };
                    let framed_ok = !room(&*ev) || before.as_ref().zip(ev.evaluate(&build(&base, &mixed(&[]), &g)).as_ref()).is_some_and(|(b, a)| held(a, b));
                    if framed_ok {
                        let (faced, _, _) = culprits(&g, MAX_CHECKS, &mut |set| (ev.now() < t_end && room(&*ev)).then(|| before.as_ref().zip(ev.evaluate(&build(&base, &mixed(set), &g)).as_ref()).is_some_and(|(b, a)| held(a, b))));
                        if trace {
                            let framed: Vec<&str> = g.iter().filter(|i| !faced.contains(i)).filter_map(|&i| joints[i]["name"].as_str()).collect();
                            eprintln!("trace-check: on frames {:?}", framed);
                        }
                        joints = mixed(&faced);
                        found = Some((g, moving, unchecked));
                    }
                }
            }
            // (else on the design itself: a large assembly is rebuilt whole for each check)
            let (g, moving, unchecked) = match found {
                Some(f) => f,
                // (nothing to check them on)
                None if large || !room(&*ev) => (vec![], vec![], all.clone()),
                None => culprits(&all, MAX_CHECKS, &mut |set| (ev.now() < t_end && room(&*ev)).then(|| before.as_ref().zip(ev.evaluate(&build(&base, &joints, set)).as_ref()).is_some_and(|(b, a)| held(a, b)))),
            };
            for i in moving {
                skipped.push((joints[i]["name"].as_str().unwrap_or("").to_string(), "it would move a part from where SolidWorks placed it".into()));
            }
            for i in unchecked {
                skipped.push((joints[i]["name"].as_str().unwrap_or("").to_string(), if proxy_ok || !large { "not checked: the search for the joints that would move parts stopped".to_string() } else { proxy_why.clone() }));
            }
            g
        };
        taken = good.len();
        *design = build(&base, &joints, &good);
        if taken == 0 {
            design.as_object_mut().map(|o| o.remove("assembly"));
        }
    }    (taken, skipped)
}

/// Without a solved-placement check, a face reference may resolve differently when the
/// assembly is opened. Use the corresponding local frames, which retain the saved placement.
fn joint_for_check(faces: Value, frames: &Value, checks_motion: bool) -> Value {
    if checks_motion { faces } else { frames.clone() }
}

/// The joints of `all` that keep every part in place together, found by halves: a chunk is
/// kept where it adds to those kept without moving anything, else halved, down to the single
/// joints that move a part. At most `cap` checks, and none once `stays` says the time is up
/// (None). Returns the joints kept, those that move a part, and those not checked.
fn culprits(all: &[usize], cap: usize, stays: &mut dyn FnMut(&[usize]) -> Option<bool>) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let (mut good, mut moving, mut unchecked) = (Vec::new(), Vec::new(), Vec::new());
    let mut queue: std::collections::VecDeque<Vec<usize>> = std::collections::VecDeque::new();
    let mid = all.len() / 2;
    queue.push_back(all[..mid].to_vec());
    queue.push_back(all[mid..].to_vec());
    let mut checks = 0usize;
    while let Some(chunk) = queue.pop_front() {
        if chunk.is_empty() {
            continue;
        }
        checks += 1;
        if checks > cap {
            unchecked.extend(chunk);
            continue;
        }
        let mut trial = good.clone();
        trial.extend(&chunk);
        let Some(ok) = stays(&trial) else {
            unchecked.extend(chunk);
            continue;
        };
        if ok {
            good = trial;
        } else if chunk.len() == 1 {
            moving.push(chunk[0]);
        } else {
            let h = chunk.len() / 2;
            queue.push_front(chunk[h..].to_vec());
            queue.push_front(chunk[..h].to_vec());
        }
    }
    (good, moving, unchecked)
}

/// The design with each part's solid replaced by one body of three small cubes (not in a line,
/// so that any move of the part moves its centre of mass or its box), for checking where joints leave the parts without
/// rebuilding them. Component patterns stay; every other feature goes.
fn proxy_design(base: &Value, next: i64) -> Value {
    // (everything but the features, which can be hundreds of megabytes of solids)
    let mut d = Value::Object(base.as_object().map(|o| o.iter().filter(|(k, _)| *k != "features").map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default());
    let feats: &[Value] = base["features"].as_array().map_or(&[], |v| v.as_slice());
    let mut comps: Vec<i64> = feats.iter().filter(|f| f["type"] != "pattern").filter_map(|f| f["component"].as_i64()).filter(|c| *c != 0).collect();
    comps.sort();
    comps.dedup();
    let mut out: Vec<Value> = Vec::new();
    let mut id = next.max(base["next_id"].as_i64().unwrap_or(0));
    for c in comps {
        // (one body of the three, so that a design of thousands of placements has a body each,
        // not three: what measuring them gives a plugin back is 1 MiB at most; its centre of
        // mass and its box together move with any move of the part)
        let body = format!("stand-in {c}");
        for (k, corner) in [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 20.0, 0.0]].iter().enumerate() {
            let mut f = json!({"id": id, "name": format!("stand-in {c}.{k}"), "suppressed": false, "component": c, "type": "box",
                               "corner": corner, "length": "1", "width": "1", "height": "1", "param_names": []});
            if k == 0 {
                f["operation"] = json!("new_body");
                f["body_names"] = json!([body]);
            } else {
                f["operation"] = json!("join");
                f["targets"] = json!([body]);
                f["touching"] = json!("one_body");
            }
            out.push(f);
            id += 1;
        }
    }
    out.extend(feats.iter().filter(|f| f["type"] == "pattern").cloned());
    d["features"] = Value::Array(out);
    d["next_id"] = json!(id);
    d
}

/// A row (`n1` placements `s1` apart) or grid (and `n2` rows `s2` apart) among one component's
/// placements, turned alike: the seed (the first in order `seed_ok` allows from which one is
/// found), the copies (each `copy_ok`) and the directions.
#[allow(clippy::type_complexity)]
fn find_grid(v: &[&Value], n1: usize, s1: f64, n2: usize, s2: f64, seed_ok: &dyn Fn(i64) -> bool, copy_ok: &dyn Fn(i64) -> bool) -> Option<(i64, Vec<i64>, [f64; 3], Option<[f64; 3]>)> {
    let id = |o: &Value| o["id"].as_i64().unwrap_or(0);
    let pos = |o: &Value| -> [f64; 3] { [0, 1, 2].map(|k| o["transform"][3][k].as_f64().unwrap_or(0.0)) };
    let rot = |o: &Value| -> Vec<f64> { (0..3).flat_map(|i| (0..3).map(move |k| (i, k))).map(|(i, k)| o["transform"][i][k].as_f64().unwrap_or(0.0)).collect() };
    let dist = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt();
    let tol = 1e-3 * s1.max(s2).max(1.0);
    for seed in v.iter().filter(|o| seed_ok(id(o))) {
        let (p0, r0) = (pos(seed), rot(seed));
        let alike: Vec<&&Value> = v.iter().filter(|o| id(o) != id(seed) && copy_ok(id(o)) && rot(o).iter().zip(&r0).all(|(a, b)| (a - b).abs() < 1e-6)).collect();
        // the directions: towards each placement that far off
        let dirs = |s: f64| -> Vec<[f64; 3]> {
            alike.iter().map(|o| pos(o)).filter(|q| (dist(*q, p0) - s).abs() <= tol).map(|q| [0, 1, 2].map(|k| (q[k] - p0[k]) / s)).collect()
        };
        let d1s = if n1 > 1 { dirs(s1) } else { vec![[1.0, 0.0, 0.0]] };
        for d1 in d1s {
            let d2s: Vec<Option<[f64; 3]>> = if n2 > 1 { dirs(s2).into_iter().filter(|d| n1 == 1 || dot(*d, d1).abs() < 1.0 - 1e-6).map(Some).collect() } else { vec![None] };
            for d2 in d2s {
                let mut outs = Vec::new();
                for j in 0..n2 {
                    for i in 0..n1 {
                        if i == 0 && j == 0 {
                            continue;
                        }
                        let want = [0, 1, 2].map(|k| p0[k] + i as f64 * s1 * d1[k] + d2.map_or(0.0, |d| j as f64 * s2 * d[k]));
                        if let Some(o) = alike.iter().find(|o| dist(pos(o), want) < tol) {
                            outs.push(id(o));
                        }
                    }
                }
                if outs.len() == n1 * n2 - 1 {
                    return Some((id(seed), outs, d1, d2));
                }
            }
        }
    }
    None
}

/// `n` placements of one component round an axis, `step` degrees apart, turned with it: the seed
/// (the first `seed_ok` allows from which they are found), the copies in order round the axis
/// (each `copy_ok`), a point on the axis and its direction (the copies turn about it the right
/// way round).
#[allow(clippy::type_complexity)]
fn find_ring(v: &[&Value], n: usize, step: f64, seed_ok: &dyn Fn(i64) -> bool, copy_ok: &dyn Fn(i64) -> bool) -> Option<(i64, Vec<i64>, [f64; 3], [f64; 3])> {
    let id = |o: &Value| o["id"].as_i64().unwrap_or(0);
    let pos = |o: &Value| -> [f64; 3] { [0, 1, 2].map(|k| o["transform"][3][k].as_f64().unwrap_or(0.0)) };
    // the turn as rows (`m[row][col]`; the transform keeps columns)
    let rot = |o: &Value| -> [[f64; 3]; 3] { [0, 1, 2].map(|r| [0, 1, 2].map(|c| o["transform"][c][r].as_f64().unwrap_or(0.0))) };
    let mul = |a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]| -> [[f64; 3]; 3] { [0, 1, 2].map(|r| [0, 1, 2].map(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum())) };
    let tr = |a: &[[f64; 3]; 3]| -> [[f64; 3]; 3] { [0, 1, 2].map(|r| [0, 1, 2].map(|c| a[c][r])) };
    let apply = |a: &[[f64; 3]; 3], p: [f64; 3]| -> [f64; 3] { [0, 1, 2].map(|r| (0..3).map(|k| a[r][k] * p[k]).sum()) };
    let same = |a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]| (0..3).all(|r| (0..3).all(|c| (a[r][c] - b[r][c]).abs() < 1e-6));
    let theta = step.to_radians();
    for seed in v.iter().filter(|o| seed_ok(id(o))) {
        let (rs, ps) = (rot(seed), pos(seed));
        for cand in v.iter().filter(|o| id(o) != id(seed) && copy_ok(id(o))) {
            // the turn from the seed to this one: by the step, about some axis
            let r = mul(&rot(cand), &tr(&rs));
            let ang = (((r[0][0] + r[1][1] + r[2][2]) - 1.0) / 2.0).clamp(-1.0, 1.0).acos();
            if (ang - theta).abs() > 1e-5 || ang.sin().abs() < 1e-6 {
                continue;
            }
            let s2 = 2.0 * ang.sin();
            let a = [(r[2][1] - r[1][2]) / s2, (r[0][2] - r[2][0]) / s2, (r[1][0] - r[0][1]) / s2];
            // the axis's point: p' = R (p - c) + c, solved across the axis
            let pc = pos(cand);
            let rp = apply(&r, ps);
            let b = [0, 1, 2].map(|k| pc[k] - rp[k]);
            let u = across(a);
            let w = cross(a, u);
            let (al, be) = (1.0 - ang.cos(), ang.sin());
            let (bu, bw) = (dot(b, u), dot(b, w));
            let d = al * al + be * be;
            let (cu, cw) = ((al * bu - be * bw) / d, (be * bu + al * bw) / d);
            let along = dot(ps, a);
            let c = [0, 1, 2].map(|k| cu * u[k] + cw * w[k] + along * a[k]);
            // every copy where the turn by k steps puts the seed
            let size = [0, 1, 2].map(|k| ps[k] - c[k]);
            let tol = 1e-3 * dot(size, size).sqrt().max(1.0);
            let mut rk = r;
            let mut outs = Vec::new();
            for _ in 1..n {
                let want_r = mul(&rk, &rs);
                let q = apply(&rk, size);
                let want_p = [0, 1, 2].map(|k| q[k] + c[k]);
                let Some(o) = v.iter().find(|o| id(o) != id(seed) && copy_ok(id(o)) && same(&rot(o), &want_r) && (0..3).all(|k| (pos(o)[k] - want_p[k]).abs() < tol)) else { break };
                outs.push(id(o));
                rk = mul(&r, &rk);
            }
            if outs.len() == n - 1 {
                return Some((id(seed), outs, c, a));
            }
        }
    }
    None
}

/// The names of the assembly's own (`Local …`) component patterns of every kind, those
/// `add_patterns` doesn't take included (a pattern driven by a part's feature, say).
pub fn local_patterns(sw: &SwFile) -> Vec<String> {
    let Some(kw) = sw.xml("swXmlContents/KeyWords") else { return vec![] };
    let re = Regex::new(r"<Feature\b([^>]*?)/?>").unwrap();
    re.captures_iter(&kw).map(|c| attrs(&c[1])).filter(|a| a.get("Type").is_some_and(|t| (t.starts_with("Local") || t.starts_with("Lokales")) && (t.contains("Pattern") || t.contains("Muster"))))
        .map(|a| a.get("Name").cloned().unwrap_or_default()).collect()
}

/// Whether a KeyWords feature type is a local component pattern, and whether a circular one.
fn local_pattern(ty: &str) -> Option<bool> {
    let linear = ty.contains("lineares Muster") || ty.contains("Linear Pattern") || ty.contains("LPattern");
    let circular = ty.contains("Kreismuster") || ty.contains("Circular Pattern") || ty.contains("CirPattern");
    ((ty.starts_with("Lokales") || ty.starts_with("Local")) && (linear || circular)).then_some(circular)
}

/// The assembly's own linear component patterns (`Local Linear
/// Pattern`: KeyWords gives the count as D1 and the spacing as D3), each as a SolidCraft
/// component pattern: the instances it made are the placements of one component in a row, the
/// seed's spacing apart; the pattern keeps them, with its count and spacing as parameters
/// (`<pattern>_D1`, `<pattern>_D3`). A pattern of two directions, of a component also placed
/// elsewhere, or whose row isn't found is left as placements. Returns the patterns taken and the
/// ones left, with why.
pub fn add_patterns(sw: &SwFile, design: &mut Value, ev: &mut dyn crate::verify::Evaluator) -> (Vec<String>, Vec<(String, String)>) {
    let (mut taken, mut left) = (Vec::new(), Vec::new());
    let Some(kw) = sw.xml("swXmlContents/KeyWords") else { return (taken, left) };
    let feat_re = Regex::new(r"(?s)<Feature\b([^>]*?)(/>|>(.*?)</Feature>)").unwrap();
    let dim_re = Regex::new(r#"<Dimension Name="(D\d+)">([^<]*)<"#).unwrap();
    let occs = design["occurrences"].as_array().cloned().unwrap_or_default();
    let mut used: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut next = design["next_id"].as_i64().unwrap_or(1);
    let (mut feats, mut params): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
    // each pattern taken: its name, its features and parameters, the placements it makes
    #[allow(clippy::type_complexity)]
    let mut groups: Vec<(String, std::ops::Range<usize>, std::ops::Range<usize>, Vec<i64>)> = Vec::new();
    let pos = |o: &Value| -> [f64; 3] { [0, 1, 2].map(|k| o["transform"][3][k].as_f64().unwrap_or(0.0)) };
    let rot = |o: &Value| -> Vec<f64> { (0..3).flat_map(|i| (0..3).map(move |k| (i, k))).map(|(i, k)| o["transform"][i][k].as_f64().unwrap_or(0.0)).collect() };
    // the top-level placements a mate names (directly, or a part inside them)
    let mates = crate::mates::read(sw);
    let mated: std::collections::HashSet<i64> = mates
        .iter()
        .flat_map(|m| m.instances.iter().cloned().chain(m.entities.iter().filter_map(|e| e.component.clone())))
        .filter_map(|i| occurrence_for(&occs, &i).and_then(|ch| ch[0]["id"].as_i64()))
        .collect();
    // (without mates read, nothing tells a pattern's copies from other placements)
    let relaxed = !mates.is_empty();
    for c in feat_re.captures_iter(&kw) {
        let a = attrs(&c[1]);
        let (name, ty) = (a.get("Name").cloned().unwrap_or_default(), a.get("Type").cloned().unwrap_or_default());
        let Some(circular) = local_pattern(&ty) else { continue };
        if circular {
            // the count (D1) and the angle between copies (D2) or the whole angle shared evenly
            // (D3; 360°: all round)
            let raw: HashMap<String, f64> = dim_re
                .captures_iter(c.get(3).map_or("", |m| m.as_str()))
                .filter_map(|d| Some((d[1].to_string(), d[2].trim().trim_end_matches('°').trim().replace(',', ".").parse().ok()?)))
                .collect();
            let Some(n) = raw.get("D1").map(|v| v.round() as usize).filter(|n| *n >= 2) else { continue };
            let (step, whole) = match (raw.get("D2"), raw.get("D3")) {
                (Some(&s), _) => (s, if (s * n as f64 - 360.0).abs() < 1e-6 { 360.0 } else { s * (n - 1) as f64 }),
                (None, Some(&t)) => (if (t - 360.0).abs() < 1e-6 { t / n as f64 } else { t / (n - 1) as f64 }, t),
                _ => continue,
            };
            let mut by_comp: Vec<(i64, Vec<&Value>)> = Vec::new();
            for o in occs.iter().filter(|o| o["parent"] == 0 && !used.contains(&o["id"].as_i64().unwrap_or(0))) {
                let cid = o["component"].as_i64().unwrap_or(0);
                match by_comp.iter_mut().find(|c| c.0 == cid) {
                    Some(c) => c.1.push(o),
                    None => by_comp.push((cid, vec![o])),
                }
            }
            by_comp.sort_by_key(|c| (c.1.len() != n, c.0));
            let mut ring = None;
            for (cid, mut v) in by_comp.into_iter().filter(|(_, v)| v.len() >= n) {
                v.sort_by_key(|o| o["name"].as_str().and_then(|s| s.rsplit_once(':')).and_then(|x| x.1.parse::<i64>().ok()).unwrap_or(0));
                let first = occs.iter().find(|o| o["component"].as_i64() == Some(cid)).and_then(|o| o["id"].as_i64());
                let exact = v.len() == n;
                // (as for rows: from its first placement, copies no mate names, unless the
                // component is placed exactly that often)
                let found = find_ring(&v, n, step, &|id| !used.contains(&id) && (exact || Some(id) == first), &|id| !used.contains(&id) && (exact || !(relaxed && mated.contains(&id))));
                if let Some(r) = found.filter(|_| exact || relaxed) {
                    ring = Some((cid, r));
                    break;
                }
            }
            let Some((cid, (_seed, outs, origin, axis))) = ring else {
                left.push((name, "its placements round an axis aren't found".into()));
                continue;
            };
            let (f0, q0) = (feats.len(), params.len());
            let p = name.replace(|ch: char| !ch.is_alphanumeric(), "_");
            let (pn, pa) = (format!("{p}_D1"), format!("{p}_angle"));
            params.push(json!({"name": pn, "expr": format!("{n}"), "unit": "", "model": false, "comment": format!("{name}: count")}));
            params.push(json!({"name": pa, "expr": format!("{} deg", (whole * 1e6).round() / 1e6), "unit": "deg", "model": false, "comment": format!("{name}: angle")}));
            feats.push(json!({"id": next, "name": name, "suppressed": false, "type": "pattern", "features": [],
                              "pattern": {"type": "circular", "origin": origin, "axis": axis, "count": pn, "angle": pa},
                              "components": [cid], "occurrences": outs}));
            next += 1;
            used.extend(outs.iter().copied());
            groups.push((name.clone(), f0..feats.len(), q0..params.len(), outs));
            continue;
        }
        let dims: HashMap<String, f64> = dim_re.captures_iter(c.get(3).map_or("", |m| m.as_str())).filter_map(|d| Some((d[1].to_string(), d[2].trim().replace(',', ".").parse().ok()?))).collect();
        let (Some(&n1), Some(&s1)) = (dims.get("D1"), dims.get("D3")) else { continue };
        // a second direction: count D2, spacing D4
        let (n2, s2) = (dims.get("D2").copied().unwrap_or(1.0), dims.get("D4").copied().unwrap_or(0.0));
        let (n1, n2) = (n1.round() as usize, n2.round().max(1.0) as usize);
        if n1 < 1 || n1 * n2 < 2 || (n1 > 1 && s1 <= 0.0) || (n2 > 1 && s2 <= 0.0) {
            continue;
        }
        let total = n1 * n2;
        // a component placed n1 × n2 times at the top level, on a grid s1 and s2 apart from the
        // placement SolidWorks numbered first (the seed), its placements turned alike
        let mut by_comp: HashMap<i64, Vec<&Value>> = HashMap::new();
        for o in occs.iter().filter(|o| o["parent"] == 0 && !used.contains(&o["id"].as_i64().unwrap_or(0))) {
            by_comp.entry(o["component"].as_i64().unwrap_or(0)).or_default().push(o);
        }
        let mut found: Option<(i64, Vec<i64>, [f64; 3], Option<[f64; 3]>)> = None;
        let mut comps: Vec<_> = by_comp.into_iter().filter(|(_, v)| v.len() == total).collect();
        comps.sort_by_key(|c| c.0);
        let dist = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt();
        for (cid, mut v) in comps {
            v.sort_by_key(|o| o["name"].as_str().and_then(|s| s.rsplit_once(':')).and_then(|x| x.1.parse::<i64>().ok()).unwrap_or(0));
            let p0 = pos(v[0]);
            // a direction: towards the nearest other placement that far off (and across `not`)
            let dir_at = |s: f64, not: Option<[f64; 3]>| -> Option<[f64; 3]> {
                v[1..].iter().map(|o| pos(o)).filter(|q| (dist(*q, p0) - s).abs() <= 1e-3 * s.max(1.0)).find_map(|q| {
                    let d = [q[0] - p0[0], q[1] - p0[1], q[2] - p0[2]].map(|x| x / s);
                    not.is_none_or(|n| dot(n, d).abs() < 1.0 - 1e-6).then_some(d)
                })
            };
            let Some(d1) = (if n1 > 1 { dir_at(s1, None) } else { Some([1.0, 0.0, 0.0]) }) else { continue };
            let d2 = if n2 > 1 { match dir_at(s2, (n1 > 1).then_some(d1)) { Some(d) => Some(d), None => continue } } else { None };
            let r0 = rot(v[0]);
            let mut outs = Vec::new();
            for j in 0..n2 {
                for i in 0..n1 {
                    if i == 0 && j == 0 {
                        continue;
                    }
                    let want = [0, 1, 2].map(|k| p0[k] + i as f64 * s1 * d1[k] + d2.map_or(0.0, |d| j as f64 * s2 * d[k]));
                    let tol = 1e-3 * s1.max(s2).max(1.0);
                    if let Some(o) = v[1..].iter().find(|o| dist(pos(o), want) < tol && rot(o).iter().zip(&r0).all(|(a, b)| (a - b).abs() < 1e-6)) {
                        outs.push(o["id"].as_i64().unwrap_or(0));
                    }
                }
            }
            if outs.len() == total - 1 {
                found = Some((cid, outs, d1, d2));
                break;
            }
        }
        // Else a component placed elsewhere too, or a pattern of several seeds: every row or grid
        // among a component's placements whose copies no mate names (SolidWorks drives a
        // pattern's copies by the pattern: they have no mates of their own).
        let mut grids: Vec<(i64, Vec<i64>, [f64; 3], Option<[f64; 3]>)> = found.into_iter().collect();
        if grids.is_empty() && relaxed {
            let mut by_comp: Vec<(i64, Vec<&Value>)> = Vec::new();
            for o in occs.iter().filter(|o| o["parent"] == 0 && !used.contains(&o["id"].as_i64().unwrap_or(0))) {
                let cid = o["component"].as_i64().unwrap_or(0);
                match by_comp.iter_mut().find(|c| c.0 == cid) {
                    Some(c) => c.1.push(o),
                    None => by_comp.push((cid, vec![o])),
                }
            }
            by_comp.sort_by_key(|c| c.0);
            for (cid, mut v) in by_comp.into_iter().filter(|(_, v)| v.len() >= total) {
                v.sort_by_key(|o| o["name"].as_str().and_then(|s| s.rsplit_once(':')).and_then(|x| x.1.parse::<i64>().ok()).unwrap_or(0));
                let mut taken_here: Vec<i64> = Vec::new();
                // (SolidCraft patterns a component from its first placement: the seed must be it)
                let first = occs.iter().find(|o| o["component"].as_i64() == Some(cid)).and_then(|o| o["id"].as_i64());
                loop {
                    let free = |id: i64| !taken_here.contains(&id) && !used.contains(&id);
                    let Some((seed, outs, d1, d2)) = find_grid(&v, n1, s1, n2, s2, &|id| free(id) && Some(id) == first, &|id| free(id) && !mated.contains(&id)) else { break };
                    taken_here.extend(outs.iter().copied());
                    taken_here.push(seed);
                    grids.push((cid, outs, d1, d2));
                    if grids.len() >= MAX_PATTERN_SEEDS {
                        break;
                    }
                }
            }
        }
        if grids.is_empty() {
            left.push((name, "its placements on a row or grid aren't found (a component placed elsewhere too, or several seeds)".into()));
            continue;
        }
        // the count and spacing as parameters, once; a SolidCraft pattern per seed on them
        let (f0, q0) = (feats.len(), params.len());
        let mut gouts: Vec<i64> = Vec::new();
        let p = name.replace(|ch: char| !ch.is_alphanumeric(), "_");
        let (pn, ps, qn, qs) = (format!("{p}_D1"), format!("{p}_D3"), format!("{p}_D2"), format!("{p}_D4"));
        params.push(json!({"name": pn, "expr": format!("{n1}"), "unit": "", "model": false, "comment": format!("{name}: count")}));
        params.push(json!({"name": ps, "expr": format!("{} mm", (s1 * 1e6).round() / 1e6), "unit": "mm", "model": false, "comment": format!("{name}: spacing")}));
        if n2 > 1 {
            params.push(json!({"name": qn, "expr": format!("{n2}"), "unit": "", "model": false, "comment": format!("{name}: count, second direction")}));
            params.push(json!({"name": qs, "expr": format!("{} mm", (s2 * 1e6).round() / 1e6), "unit": "mm", "model": false, "comment": format!("{name}: spacing, second direction")}));
        }
        for (k, (cid, outs, dir, dir2)) in grids.into_iter().enumerate() {
            let mut pat = json!({"type": "rectangular", "dir1": dir, "count1": pn, "spacing1": ps});
            if let Some(d2) = dir2 {
                pat["dir2"] = json!(d2);
                pat["count2"] = json!(qn);
                pat["spacing2"] = json!(qs);
            }
            let fname = if k == 0 { name.clone() } else { format!("{name} ({})", k + 1) };
            feats.push(json!({"id": next, "name": fname, "suppressed": false, "type": "pattern", "features": [],
                              "pattern": pat, "components": [cid], "occurrences": outs}));
            next += 1;
            used.extend(outs.iter().copied());
            gouts.extend(outs.iter().copied());
        }
        groups.push((name.clone(), f0..feats.len(), q0..params.len(), std::mem::take(&mut gouts)));
    }
    if !groups.is_empty() {
        // the check: the placements the patterns make are where SolidWorks has them (each body's
        // centre of mass and the box of all as before); a pattern that would move them stays
        // placements
        // (on the design's stand-in of small cubes: where a placement goes doesn't hang on the
        // part's solid, and a check of the whole design can take minutes)
        let base = proxy_design(design, next);
        let before = ev.evaluate(&base);
        let apply = |set: &[usize]| -> Value {
            let mut d = base.clone();
            let outs: std::collections::HashSet<i64> = set.iter().flat_map(|&g| groups[g].3.iter().copied()).collect();
            if let Some(os) = d["occurrences"].as_array_mut() {
                for o in os.iter_mut().filter(|o| outs.contains(&o["id"].as_i64().unwrap_or(0))) {
                    o["grounded"] = json!(false);
                }
            }
            if let Some(fs) = d["features"].as_array_mut() {
                fs.extend(set.iter().flat_map(|&g| feats[groups[g].1.clone()].iter().cloned()));
            }
            if let Some(ps) = d["params"].as_array_mut() {
                ps.extend(set.iter().flat_map(|&g| params[groups[g].2.clone()].iter().cloned()));
            }
            d["next_id"] = json!(next);
            d
        };
        let near = |a: Option<[f64; 3]>, b: Option<[f64; 3]>| a.zip(b).is_some_and(|(a, b)| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3));
        let mut stays = |set: &[usize]| -> bool {
            let after = ev.evaluate(&apply(set));
            before.as_ref().zip(after.as_ref()).is_some_and(|(b, a)| {
                a.errors.is_empty() && near(a.lo, b.lo) && near(a.hi, b.hi) && near(a.com, b.com) && a.coms.len() == b.coms.len() && a.coms.iter().zip(&b.coms).all(|(x, y)| x.is_none() && y.is_none() || near(*x, *y))
                    && a.boxes.len() == b.boxes.len() && a.boxes.iter().zip(&b.boxes).all(|(x, y)| match (x, y) { (Some(x), Some(y)) => (0..6).all(|k| (x[k] - y[k]).abs() < 1e-3), (None, None) => true, _ => false })
            })
        };
        let all: Vec<usize> = (0..groups.len()).collect();
        let mut keep = all.clone();
        if !stays(&all) {
            keep.clear();
            for g in all {
                let mut t = keep.clone();
                t.push(g);
                if stays(&t) {
                    keep = t;
                } else {
                    left.push((groups[g].0.clone(), "the pattern would move its placements from where SolidWorks has them".to_string()));
                }
            }
        }
        // the design itself with the patterns kept (the stand-in's cubes only checked them)
        if let Some(os) = design["occurrences"].as_array_mut() {
            let outs: std::collections::HashSet<i64> = keep.iter().flat_map(|&g| groups[g].3.iter().copied()).collect();
            for o in os.iter_mut().filter(|o| outs.contains(&o["id"].as_i64().unwrap_or(0))) {
                o["grounded"] = json!(false);
            }
        }
        if let Some(fs) = design["features"].as_array_mut() {
            fs.extend(keep.iter().flat_map(|&g| feats[groups[g].1.clone()].iter().cloned()));
        }
        if let Some(ps) = design["params"].as_array_mut() {
            ps.extend(keep.iter().flat_map(|&g| params[groups[g].2.clone()].iter().cloned()));
        }
        design["next_id"] = json!(next);
        taken = keep.iter().map(|&g| groups[g].0.clone()).collect();
    }
    (taken, left)
}

#[cfg(test)]
mod tests {
    use super::{coaxial, explicit_face_identity, explicit_parallel_pair_holds, joint_for_check, legacy_owner_issue, lookup_paths, outer_centre, parse_tree, placement, saved_path_ends, split_missing, unique_legacy_pair, unique_saved_round, unique_saved_surface};

    struct AlwaysEvaluates;
    impl crate::verify::Evaluator for AlwaysEvaluates {
        fn evaluate(&mut self, _design: &serde_json::Value) -> Option<crate::verify::Eval> {
            Some(crate::verify::Eval {
                volume: Some(1.0), area: Some(6.0), lo: Some([0.0; 3]), hi: Some([1.0; 3]),
                errors: vec![], failed: vec![], com: Some([0.5; 3]), bodies: vec!["mock".into()],
                names: vec!["mock".into()], coms: vec![Some([0.5; 3])], boxes: vec![Some([0.0, 0.0, 0.0, 1.0, 1.0, 1.0])], volumes: vec![Some(1.0)],
            })
        }
        fn edges(&mut self, _design: &serde_json::Value) -> Option<serde_json::Value> { None }
        fn faces(&mut self, _design: &serde_json::Value) -> Option<serde_json::Value> { None }
        fn difference_volume(&mut self, _target: &serde_json::Value, _tool: &serde_json::Value) -> Option<f64> { None }
        fn now(&self) -> f64 { 0.0 }
    }

    fn frame_design(tree: &super::Tree) -> serde_json::Value {
        use std::collections::{HashMap, HashSet, VecDeque};
        use serde_json::json;
        let mut components = vec![json!({"id": 0, "name": "root", "parent": 0})];
        let mut occurrences = Vec::new();
        let mut comp_of = HashMap::from([(tree.root.clone(), 0i64)]);
        let mut queue = VecDeque::from([(tree.root.clone(), 0i64, 0usize)]);
        let mut expanded = HashSet::new();
        let mut next = 1i64;
        while let Some((mid, parent_component, depth)) = queue.pop_front() {
            if !expanded.insert(mid.clone()) || depth > super::MAX_DEPTH { continue; }
            let Some(model) = tree.models.get(&mid) else { continue };
            for inst in &model.instances {
                let Some(child) = tree.models.get(&inst.model) else { continue };
                let Some(transform) = placement(&inst.transform) else { continue };
                let component = *comp_of.entry(inst.model.clone()).or_insert_with(|| {
                    let id = next;
                    next += 1;
                    components.push(json!({"id": id, "name": child.name, "parent": parent_component}));
                    id
                });
                let id = next;
                next += 1;
                occurrences.push(json!({"id": id, "component": component, "parent": parent_component,
                    "name": format!("{}:{}", inst.name, inst.number), "transform": transform, "grounded": parent_component == 0}));
                queue.push_back((inst.model.clone(), component, depth + 1));
            }
        }
        json!({"format": super::FORMAT, "name": "frame probe", "units": "mm", "params": [], "components": components,
            "occurrences": occurrences, "features": [], "next_id": next})
    }

    #[test]
    fn explicit_surface_ids_and_ambiguous_saved_geometry_are_rejected() {
        assert_eq!(explicit_face_identity("moSimpleSurfIdRep_c,39,31"), Some((39, 31)));
        assert_eq!(explicit_face_identity("moFromSktEntSurfIdRep_c,58,30"), Some((58, 30)));
        assert_eq!(explicit_face_identity("moFromSktEnt3IntSurfIdRep_c,404,7,-1,0"), None);
        assert_eq!(explicit_face_identity("moSimpleSurfIdRep_c,39,31,extra"), None);
        let one = ([0.0; 3], [0.0, 0.0, 1.0], 1.0);
        assert_eq!(unique_saved_round(&std::collections::HashSet::from([1]), 1, &[one]), Some(one));
        assert_eq!(unique_saved_round(&std::collections::HashSet::from([1]), 2, &[one]), None);
        assert_eq!(unique_saved_round(&std::collections::HashSet::from([1]), 2, &[one, one]), None);
        assert_eq!(unique_saved_round(&std::collections::HashSet::from([1, 2]), 2, &[one]), None);
        assert_eq!(unique_saved_round(&std::collections::HashSet::new(), 0, &[]), None);
        let plane = ("plane", [0.0; 3], [0.0, 0.0, 1.0], None);
        assert_eq!(unique_saved_surface(&std::collections::HashSet::from([1]), 1, &[plane]), Some(plane));
        assert_eq!(unique_saved_surface(&std::collections::HashSet::from([1]), 2, &[plane]), None);
        assert_eq!(unique_saved_surface(&std::collections::HashSet::from([1, 2]), 2, &[plane]), None);
        assert_eq!(unique_saved_surface(&std::collections::HashSet::from([1]), 1, &[plane, plane]), None);
    }

    #[test]
    fn explicit_parallel_recovery_requires_parallel_planar_sides() {
        let plane = |dir| Entity { kind: "plane", component: None, face: None, point: [0.0; 3], dir, radius: None };
        let cylinder = Entity { kind: "cylinder", component: None, face: None, point: [0.0; 3], dir: [0.0, 0.0, 1.0], radius: Some(2.0) };
        assert!(explicit_parallel_pair_holds(&plane([0.0, 0.0, 1.0]), &plane([0.0, 0.0, -1.0])));
        assert!(!explicit_parallel_pair_holds(&plane([0.0, 0.0, 1.0]), &plane([0.0, 1.0, 0.0])));
        assert!(!explicit_parallel_pair_holds(&plane([0.0, 0.0, 1.0]), &cylinder));
    }
    #[test]
    fn explicit_coincident_faces_must_already_meet_at_kernel_precision() {
        let plane = |point, dir| crate::mates::Entity { kind: "plane", component: None, face: None, point, dir, radius: None };
        let cylinder = |point, dir| crate::mates::Entity { kind: "cylinder", component: None, face: None, point, dir, radius: Some(5.0) };
        assert!(super::explicit_coincident_holds(&plane([0.0; 3], [0.0, 0.0, 1.0]), &plane([10.0, 0.0, 0.0], [0.0, 0.0, -1.0]), false));
        assert!(!super::explicit_coincident_holds(&plane([0.0; 3], [0.0, 0.0, 1.0]), &plane([10.0, 0.0, 5e-7], [0.0, 0.0, 1.0]), false));
        assert!(!super::explicit_coincident_holds(&cylinder([0.0; 3], [0.0, 0.0, 1.0]), &cylinder([0.0, 0.0, 10.0], [0.0, 0.0, -1.0]), false));
        assert!(!super::explicit_coincident_holds(&cylinder([0.0; 3], [0.0, 0.0, 1.0]), &cylinder([5e-7, 0.0, 10.0], [0.0, 0.0, 1.0]), false));
        assert!(super::explicit_coincident_holds(&plane([0.0; 3], [0.0, 0.0, 1.0]), &cylinder([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]), true));
        assert!(!super::explicit_coincident_holds(&plane([0.0; 3], [0.0, 0.0, 1.0]), &cylinder([1.0, 0.0, 5e-7], [1.0, 0.0, 0.0]), true));
    }

    /// Optional research-only corpus sweep. It runs only when the caller explicitly supplies
    /// both approved public roots; saved paths are resolved by basename inside those roots.
    #[test]
    fn public_mate_simple_surface_sweep() {
        use std::collections::HashMap;
        use std::path::{Path, PathBuf};
        use serde_json::{json, Value};
        use crate::mates::read;
        use crate::swfile::SwFile;
        let Some(roots) = std::env::var_os("SW2SC_MATE_PROBE_ROOTS") else { return };
        let roots: Vec<PathBuf> = roots.to_string_lossy().split(';').map(PathBuf::from).collect();
        if roots.len() != 2 || roots.iter().any(|r| !r.is_dir()) { return; }
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else { return };
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() { walk(&p, out); }
                else if !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("~$")) { out.push(p); }
            }
        }
        let mut files = Vec::new();
        for root in &roots { walk(root, &mut files); }
        let mut by_name: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for p in &files {
            if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("sldprt") || x.eq_ignore_ascii_case("sldasm")) { continue; }
            if let Some(name) = p.file_name() { by_name.entry(name.to_string_lossy().to_lowercase()).or_default().push(p.clone()); }
        }
        let assemblies: Vec<_> = files.iter().filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("sldasm"))).cloned().collect();
        let (mut total_mates, mut total_pairs, mut before_entities, mut old_entities, mut combined_entities, mut eligible, mut old_pairs, mut combined_pairs, mut simple_delta, mut old_frame_emitted, mut combined_frame_emitted, mut same_owner_pairs, mut different_owner_pairs, mut recovered_top_gate_rejects) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
        let mut old_kinds = HashMap::<String, usize>::new();
        let mut combined_kinds = HashMap::<String, usize>::new();
        let mut delta_names = Vec::new();
        for path in &assemblies {
            let Ok(sw) = SwFile::open(path) else { continue };
            let Some(tree) = super::tree(&sw) else { continue };
            let Some(root) = tree.models.get(&tree.root) else { continue };
            let occs: Vec<Value> = root.instances.iter().enumerate().filter_map(|(i, inst)| {
                let transform = super::placement(&inst.transform)?;
                Some(json!({"id": i as i64 + 1, "parent": 0, "component": i as i64 + 1,
                    "name": format!("{}:{}", inst.name, inst.number), "transform": transform, "grounded": true}))
            }).collect();
            let base = read(&sw);
            total_mates += base.len();
            total_pairs += base.iter().filter(|m| m.side_refs.len() == 2).count();
            before_entities += base.iter().map(|m| m.entities.len()).sum::<usize>();
            eligible += base.iter().filter(|m| m.kind == "Concentric" && m.entities.len() < 2 && m.side_refs.len() == 2
                && m.side_refs.iter().any(|s| s.face.starts_with("moSimpleSurfIdRep_c,"))).count();
            let mut old = base.clone();
            let mut combined = base.clone();
            let assembly_dir = path.parent().unwrap_or(Path::new("."));
            let mut open = |saved: &str| {
                let name = Path::new(saved).file_name()?.to_string_lossy().to_lowercase();
                let all = by_name.get(&name)?;
                let local: Vec<_> = all.iter().filter(|p| p.starts_with(assembly_dir)).collect();
                let found = if local.len() == 1 { Some(local[0]) } else if local.is_empty() && all.len() == 1 { Some(&all[0]) } else { None }?;
                if !roots.iter().any(|r| found.starts_with(r)) { return None; }
                SwFile::open(found).ok()
            };
            super::recover_explicit_concentric_sides(&sw, &mut old, &occs, &mut open, &|| false);
            super::recover_explicit_concentric_sides(&sw, &mut combined, &occs, &mut open, &|| false);
            super::recover_explicit_simple_concentric_sides(&sw, &mut combined, &occs, &mut open, &|| false);
            old_entities += old.iter().map(|m| m.entities.len()).sum::<usize>();
            combined_entities += combined.iter().map(|m| m.entities.len()).sum::<usize>();
            for (i, ((before, old_mate), candidate)) in base.iter().zip(&old).zip(&combined).enumerate() {
                let _ = i;
                if before.entities.len() < 2 && old_mate.entities.len() == 2 {
                    old_pairs += 1;
                    *old_kinds.entry(old_mate.kind.clone()).or_default() += 1;
                }
                if before.entities.len() < 2 && candidate.entities.len() == 2 {
                    combined_pairs += 1;
                    *combined_kinds.entry(candidate.kind.clone()).or_default() += 1;
                    if candidate.entities[0].component == candidate.entities[1].component {
                        same_owner_pairs += 1;
                    } else {
                        different_owner_pairs += 1;
                    }
                }
                if old_mate.entities.len() < 2 && candidate.entities.len() == 2
                    && candidate.kind == "Concentric" && candidate.side_refs.len() == 2
                    && candidate.side_refs.iter().any(|s| s.face.starts_with("moSimpleSurfIdRep_c,")) {
                    simple_delta += 1;
                    delta_names.push(format!("{}:{}", path.file_name().unwrap().to_string_lossy(), candidate.name));
                }
            }
            let mut old_design = frame_design(&tree);
            let mut combined_design = old_design.clone();
            let mut old_eval = AlwaysEvaluates;
            let mut combined_eval = AlwaysEvaluates;
            old_frame_emitted += super::joints(&sw, &mut old_design, &mut old_eval, &mut open, true, false).0;
            let (frame_count, frame_skipped) = super::add_joints_on_frames(&sw, &mut combined_design, &mut combined_eval, &mut open);
            combined_frame_emitted += frame_count;
            recovered_top_gate_rejects += combined.iter().filter(|m| m.entities.len() == 2)
                .filter(|m| frame_skipped.iter().any(|(name, why)| name == &m.name && why == "both its sides are in one subassembly, which stays rigid")).count();
        }
        eprintln!("mate-simple-sweep assemblies={} mates={} side_ref_pairs={} before_entities={} old_entities={} combined_entities={} eligible_simple_concentric={} old_only_pairs={} combined_pairs={} incremental_simple_pairs={} no_resolver_ablation=0 old_kinds={:?} combined_kinds={:?} incremental_names={:?} same_owner_pairs={} different_owner_pairs={} recovered_top_gate_rejects={} mock_frame_source_emission_old={} mock_frame_source_emission_combined={} mock_frame_delta={}",
            assemblies.len(), total_mates, total_pairs, before_entities, old_entities, combined_entities, eligible, old_pairs, combined_pairs, simple_delta, old_kinds, combined_kinds, delta_names, same_owner_pairs, different_owner_pairs, recovered_top_gate_rejects, old_frame_emitted, combined_frame_emitted, combined_frame_emitted.saturating_sub(old_frame_emitted));
        assert_eq!(assemblies.len(), 54);
        assert_eq!(total_mates, 1622);
        assert_eq!(total_pairs, 672);
        assert!(combined_pairs >= old_pairs);
        assert_eq!(combined_pairs - old_pairs, simple_delta);
        assert!(combined_frame_emitted >= old_frame_emitted);
    }

    #[test]
    fn only_local_linear_and_circular_patterns_are_component_patterns() {
        assert_eq!(super::local_pattern("Local Linear Pattern"), Some(false));
        assert_eq!(super::local_pattern("Local Circular Pattern"), Some(true));
        assert_eq!(super::local_pattern("Linear Pattern"), None);
        assert_eq!(super::local_pattern("Local Sketch Pattern"), None);
    }

    #[test]
    fn legacy_owner_does_not_bind_an_unplaced_part_to_its_copy() {
        use crate::mates::FaceKey;
        use std::collections::HashMap;
        let key = FaceKey { feature: 1, stamp: 10, local: 0 };
        let owners = HashMap::from([(key, r"c:\source.sldprt".to_string())]);
        let mut placed = HashMap::from([(r"c:\copy.sldprt".to_string(), vec![1])]);
        assert!(legacy_owner_issue(&[key], &owners, &placed).unwrap().contains("absent"));
        placed.insert(r"c:\source.sldprt".to_string(), vec![2]);
        assert!(legacy_owner_issue(&[key], &owners, &placed).is_none());
        placed.insert(r"c:\source.sldprt".to_string(), vec![2, 3]);
        assert!(legacy_owner_issue(&[key], &owners, &placed).unwrap().contains("multiple"));
        assert!(legacy_owner_issue(&[key], &HashMap::new(), &placed).unwrap().contains("resolved"));
    }
    use crate::mates::Entity;
    use serde_json::json;

    #[test]
    fn unverified_face_snaps_use_the_saved_local_frames() {
        let faces = serde_json::json!({"a": {"occurrence": 1, "snap": {"type": "face_center", "face": "F1:face:1"}},
                                       "b": {"occurrence": 2, "snap": {"type": "circle_center", "face": "F2:face:2"}}});
        let frames = serde_json::json!({"a": {"occurrence": 1, "snap": {"type": "frame", "origin": [1, 2, 3], "z": [0, 0, 1]}},
                                        "b": {"occurrence": 2, "snap": {"type": "frame", "origin": [4, 5, 6], "z": [1, 0, 0]}}});
        assert_eq!(joint_for_check(faces.clone(), &frames, false), frames);
        assert_eq!(joint_for_check(faces.clone(), &frames, true), faces);
    }

    #[test]
    fn legacy_planes_require_one_pair_in_the_saved_placement() {
        let plane = |z, dir| Entity { kind: "plane", component: None, face: None, point: [0.0, 0.0, z], dir, radius: None };
        let a = plane(2.0, [0.0, 0.0, 1.0]);
        let b = plane(2.0, [0.0, 0.0, -1.0]);
        let off = plane(3.0, [0.0, 0.0, 1.0]);
        assert!(unique_legacy_pair(&[a.clone()], &[b.clone()]).is_some());
        assert!(unique_legacy_pair(&[a.clone(), off.clone()], &[b.clone()]).is_none());
        assert!(unique_legacy_pair(&[a.clone(), a], &[b.clone()]).is_none());
        assert!(unique_legacy_pair(&[off], &[b]).is_none());
    }

    #[test]
    fn circular_edges_require_equal_radius_and_coaxial_cylinders() {
        let a = ([1.0, 2.0, 3.0], [0.0, 0.0, 1.0], 4.0);
        assert!(coaxial(a, ([1.0, 2.0, 12.0], [0.0, 0.0, -1.0], 4.0)));
        assert!(!coaxial(a, ([1.1, 2.0, 12.0], [0.0, 0.0, 1.0], 4.0)));
        assert!(!coaxial(a, ([1.0, 2.0, 12.0], [0.0, 0.0, 1.0], 4.1)));
        assert!(!coaxial(a, ([1.0, 2.0, 12.0], [0.0, 1.0, 0.0], 4.0)));
    }

    #[test]
    fn assembly_root_uses_document_order() {
        let models = r#"<swModel id="child"/><swModel id="first"><swReference swModelRef="child"/></swModel><swModel id="second"/>"#;
        let root = |s: &str| parse_tree(&format!("<root>{s}</root>")).unwrap().root;
        assert_eq!(root(models), "first");
        let configs = r#"<swConfiguration swModelRef="missing" swMostRecentConfiguration="YES"/><swConfiguration swModelRef="first"/><swConfiguration swModelRef="second"/>"#;
        assert_eq!(root(&format!("{models}{configs}")), "first");
        assert_eq!(root(&format!(r#"{models}{configs}<swConfiguration swModelRef="second" swMostRecentConfiguration="YES"/>"#)), "second");
        let cycle = r#"<swModel id="a"><swReference swModelRef="b"/></swModel><swModel id="b"><swReference swModelRef="a"/></swModel>"#;
        assert_eq!(root(cycle), "a");
        assert_eq!(root("<swModel id='a'/><swModel id='b'/><swConfiguration swModelRef = 'b'/>"), "b");
    }

    #[test]
    fn invalid_instance_data_does_not_become_a_placement() {
        let xml = r#"<root><swModel id="root">
            <swReference swModelRef="child" swReferenceNumber="bad" swTransform="1 bad"/>
            <swReference swModelRef="child" swReferenceNumber="9223372036854775808"/>
            <swReference swModelRef="child" swReferenceNumber="-12"/>
            </swModel><swModel id="child"/></root>"#;
        let tree = parse_tree(xml).unwrap();
        let refs = &tree.models["root"].instances;
        assert_eq!(refs.iter().map(|r| r.number).collect::<Vec<_>>(), vec![0, 0, -12]);
        assert!(placement(&refs[0].transform).is_none());
        assert!(placement(&refs[1].transform).is_some());
    }

    #[test]
    fn placement_rejects_reflections_scales_and_nonfinite_values() {
        let identity = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        for (index, value) in [(0, 2.0), (10, -1.0), (3, f64::NAN), (12, f64::INFINITY), (14, 1e7)] {
            let mut t = identity;
            t[index] = value;
            assert!(placement(&t).is_none());
        }
        assert!(placement(&[1.0]).is_none());
        let mut t = identity;
        (t[0], t[1], t[4], t[5]) = (0.0, 1.000001, -1.0, 0.0);
        t[12..15].copy_from_slice(&[0.1, -0.2, 0.3]);
        assert_eq!(placement(&t).unwrap(), json!([[0.0, 1.0, 0.0, 0.0], [-1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [100.0, -200.0, 300.0, 1.0]]));
    }

    #[test]
    fn a_part_saved_elsewhere_is_looked_for_by_its_path_ends() {
        assert_eq!(saved_path_ends(r"C:\Data\bought\maker\a.SLDPRT"), vec!["Data/bought/maker/a.SLDPRT", "bought/maker/a.SLDPRT", "maker/a.SLDPRT"]);
        assert_eq!(saved_path_ends(r"a.SLDPRT"), Vec::<String>::new());
    }

    #[test]
    fn a_part_is_looked_for_at_its_saved_path_before_its_name() {
        // (a copy of the part with the same name in a subfolder must not win)
        assert_eq!(
            lookup_paths(r"C:\data\machine\top.SLDASM", r"C:\Data\Machine\a.SLDPRT"),
            vec!["a.SLDPRT", "Data/Machine/a.SLDPRT", "Machine/a.SLDPRT", "a.SLDPRT"]
        );
        assert_eq!(lookup_paths(r"C:\data\machine\top.SLDASM", r"D:\x\a.SLDPRT"), vec!["x/a.SLDPRT", "a.SLDPRT"]);
        assert_eq!(lookup_paths("", "a.SLDPRT"), vec!["a.SLDPRT"]);
    }

    #[test]
    fn parts_saved_outside_the_assembly_folder_are_said_apart() {
        let (out, gone) = split_missing(
            r"C:\data\machine\top.SLDASM",
            vec![r"C:\data\bought\maker\a.sldprt".into(), r"C:\data\machine\sub\b.SLDPRT".into(), r"D:\elsewhere\c.SLDPRT".into(), r"C:\data\d.SLDPRT".into(), r"C:\data\bought\maker\a.sldprt".into()],
        );
        assert_eq!(out, vec![r"a.sldprt (saved in C:\data\bought\maker)".to_string(), r"d.SLDPRT (saved in C:\data)".to_string()]);
        assert_eq!(gone, vec!["b.SLDPRT".to_string(), "c.SLDPRT".to_string()]);
    }

    #[test]
    fn distance_recovery_requires_parallel_planes_at_the_saved_value() {
        let a = crate::mates::Entity { kind: "plane", component: None, face: None, point: [0.0, 0.0, 0.0], dir: [0.0, 0.0, 1.0], radius: None };
        let b = crate::mates::Entity { kind: "plane", component: None, face: None, point: [2.0, 3.0, 10.0], dir: [0.0, 0.0, -1.0], radius: None };
        assert!(super::distance_planes_match(&a, &b, 10.0, 0.001));
        assert!(!super::distance_planes_match(&a, &b, 10.002, 0.001));
        let skew = crate::mates::Entity { dir: [1.0, 0.0, 0.0], ..b.clone() };
        assert!(!super::distance_planes_match(&a, &skew, 10.0, 0.001));
    }

    #[test]
    fn a_face_is_snapped_at_the_centre_of_its_outer_boundary() {
        // a 100 x 100 plate with a hole of radius 20 off its middle (as SolidCraft gives them)
        let face = json!({"name": "F1:+z", "plane_normal": [0.0, 0.0, 1.0], "centroid": [47.1467, 47.1467, 5.0]});
        let e = |n: &str, s: [f64; 3], m: [f64; 3], t: [f64; 3]| json!({"name": n, "start": s, "mid": m, "end": t});
        let edges = vec![
            e("F1:+z|F1:-x", [0.0, 100.0, 5.0], [0.0, 50.0, 5.0], [0.0, 0.0, 5.0]),
            e("F1:+z|F1:-y", [0.0, 0.0, 5.0], [50.0, 0.0, 5.0], [100.0, 0.0, 5.0]),
            e("F1:+x|F1:+z", [100.0, 0.0, 5.0], [100.0, 50.0, 5.0], [100.0, 100.0, 5.0]),
            e("F1:+y|F1:+z", [100.0, 100.0, 5.0], [50.0, 100.0, 5.0], [0.0, 100.0, 5.0]),
            e("F1:+z|F2:side", [86.3574, 81.5081, 5.0], [53.6426, 58.4919, 5.0], [86.3574, 81.5081, 5.0]),
            e("F1:-z|F1:-x", [0.0, 100.0, 0.0], [0.0, 50.0, 0.0], [0.0, 0.0, 0.0]),
        ];
        let c = outer_centre(&face, &edges).unwrap();
        assert!((c[0] - 50.0).abs() < 1e-6 && (c[1] - 50.0).abs() < 1e-6 && (c[2] - 5.0).abs() < 1e-9, "{c:?}");
        // an L: the centre of its area, not of its box
        let face = json!({"name": "F1:+z", "plane_normal": [0.0, 0.0, 1.0], "centroid": [35.0, 25.0, 5.0]});
        let pts = [[0.0, 0.0], [100.0, 0.0], [100.0, 20.0], [20.0, 20.0], [20.0, 80.0], [0.0, 80.0]];
        let edges: Vec<_> = (0..6).map(|i| {
            let (a, b) = (pts[i], pts[(i + 1) % 6]);
            e("F1:+z|F1:s", [a[0], a[1], 5.0], [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0, 5.0], [b[0], b[1], 5.0])
        }).collect();
        let c = outer_centre(&face, &edges).unwrap();
        assert!((c[0] - 35.0).abs() < 1e-6 && (c[1] - 25.0).abs() < 1e-6, "{c:?}");
    }
}
