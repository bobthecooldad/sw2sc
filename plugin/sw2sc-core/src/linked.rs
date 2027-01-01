//! A SolidWorks assembly as a folder of linked SolidCraft files: each part file one `.scprt`,
//! each subassembly one `.scasm` that links its children, and the assembly itself on top, with
//! the tree and the names SolidWorks has. An importer plugin hands over a single design, so
//! this runs beside SolidCraft, through `solidcraft-cli`: SolidCraft itself writes every link.
//!
//! `plan` lists the files to write from the assembly's component tree; `import` writes the
//! parts, then the assemblies from the bottom up, and reads the top one back to compare where
//! every part sits with where SolidWorks placed it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::assembly::{add_joints_on_frames, add_patterns, local_patterns, attrs, basename, colour_of, convert_assembly, lookup_paths, placement, stem, tree, Tree};
use crate::cli::CliEvaluator;
use crate::container::Container;
use crate::convert::{convert_part, convert_solid, Report, METADATA_KEY};
use crate::fasteners;
use crate::step::{configurations_with_solid, keep_configuration, VERSION};
use crate::swfile::SwFile;

const MAX_DEPTH: usize = 32;
/// The most placements a link keeps with its components (SolidCraft's own limit).
const MAX_PLACEMENTS: usize = 20_000;
/// How far (mm, and as a rotation's entries) a placement may be off where SolidWorks has it.
const PLACE_TOL: f64 = 1e-3;

/// The files below a folder, by their lower-case names.
pub struct Files {
    root: PathBuf,
    by_name: HashMap<String, PathBuf>,
}

impl Files {
    pub fn below(root: &Path) -> Self {
        fn index(dir: &Path, out: &mut HashMap<String, PathBuf>) {
            let mut found: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
            // files before folders: of two files of one name, the one nearer the top
            found.sort_by_key(|p| (p.is_dir(), p.clone()));
            for p in found {
                if p.is_dir() {
                    index(&p, out);
                } else if let Some(n) = p.file_name() {
                    out.entry(n.to_string_lossy().to_lowercase()).or_insert(p);
                }
            }
        }
        let mut by_name = HashMap::new();
        index(root, &mut by_name);
        Files { root: root.into(), by_name }
    }

    /// The file SolidWorks saved as `saved`: at its saved path below the folder, at that path's
    /// ends, else by its name anywhere below. `root_file` is the assembly's own saved path.
    pub fn find(&self, root_file: &str, saved: &str) -> Option<PathBuf> {
        let ways = lookup_paths(root_file, saved);
        let at_path = ways[..ways.len() - 1].iter().map(|r| self.root.join(r)).find(|f| f.is_file());
        at_path.or_else(|| self.by_name.get(&basename(saved).to_lowercase()).cloned())
    }
}

/// A file to write, and what it is written from.
#[derive(Clone, Debug)]
pub struct Doc {
    pub name: String,
    /// The SolidWorks file, or None when it wasn't found.
    pub source: Option<PathBuf>,
    /// The SolidWorks file's name, and the configuration placed.
    pub file: String,
    pub configuration: String,
    /// Of a part: the configuration whose solid the file is to hold, by the part file's own id.
    pub solid_of: Option<usize>,
    /// Of a part: the part file doesn't tell which of its solids is the configuration placed.
    pub undetermined: bool,
    /// Of a part: the box SolidWorks saved for the configuration placed, and whether the file
    /// has several configurations to choose from.
    pub bounds: Option<[f64; 6]>,
    pub several: bool,
    /// Of a part: what SolidCraft's library has for the configuration placed.
    pub fastener: Option<fasteners::Match>,
    /// The file to write, its name alone.
    pub out: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Part(usize),
    Assembly(usize),
}

/// A placement in an assembly.
#[derive(Clone, Debug)]
pub struct Child {
    pub target: Target,
    /// `bearing:3`, as SolidCraft names an occurrence.
    pub name: String,
    /// `m[column][row]`, mm.
    pub transform: Value,
    pub hidden: bool,
}

#[derive(Clone, Debug)]
pub struct Assembly {
    pub doc: Doc,
    pub children: Vec<Child>,
    /// The placements that can't be linked at all (mirrored, or with no definition).
    pub unplaced: usize,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub parts: Vec<Doc>,
    /// Each after the assemblies placed in it; the top one last.
    pub assemblies: Vec<Assembly>,
    pub notes: Vec<Note>,
}

/// Something the import couldn't carry over, or did otherwise than one might expect.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub what: String,
    pub subject: String,
    pub why: String,
}

fn note(what: &str, subject: &str, why: impl Into<String>) -> Note {
    Note { what: what.into(), subject: subject.into(), why: why.into() }
}

/// A file name Windows, macOS and Linux all take.
fn file_name(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let clean = clean.trim().trim_end_matches('.').trim_end();
    let short: String = if clean.is_empty() { "unnamed".into() } else { clean.chars().take(150).collect() };
    // (names Windows keeps for devices)
    let head = short.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&head.as_str())
        || (head.len() == 4 && (head.starts_with("COM") || head.starts_with("LPT")) && head.ends_with(|c: char| c.is_ascii_digit()));
    if device { format!("_{short}") } else { short }
}

/// What a part file says of its configurations: its own list of them, by name, and those it
/// holds a solid of.
#[derive(Clone, Debug, Default)]
pub struct Configs {
    pub ids: Vec<(String, usize)>,
    pub solids: Vec<usize>,
}

impl Configs {
    pub fn of(sw: &SwFile) -> Self {
        let listed = |stream: &str, tag: &str, name: &str, id: &str| -> Vec<(String, usize)> {
            let Some(xml) = sw.xml(stream) else { return vec![] };
            let re = regex::Regex::new(&format!(r"<{tag}\b[^>]*>")).unwrap();
            re.find_iter(&xml).filter_map(|m| { let a = attrs(m.as_str()); Some((a.get(name)?.clone(), a.get(id)?.parse().ok()?)) }).collect()
        };
        let mut ids = listed("swXmlContents/KeyWords", "Configuration", "Name", "id");
        if ids.is_empty() {
            ids = listed("swXmlContents/Features", "swConfiguration", "swName", "swID");
        }
        Configs { ids, solids: configurations_with_solid(sw) }
    }

    /// The id of the solid that is configuration `name`'s, or None where the file doesn't tell.
    /// By name: the id an assembly saved is the one the configuration had then, and a part
    /// (a library screw, say) can have been renumbered since.
    pub fn solid_for(&self, name: &str) -> Option<usize> {
        // (one configuration, one solid: there is nothing to choose)
        if self.ids.len() <= 1 && self.solids.len() == 1 {
            return Some(self.solids[0]);
        }
        let id = self.ids.iter().find(|c| c.0 == name).map(|c| c.1)?;
        self.solids.contains(&id).then_some(id)
    }
}

struct Planner<'a> {
    tree: &'a Tree,
    find: &'a dyn Fn(&str) -> Option<PathBuf>,
    configs: &'a dyn Fn(&Path) -> Configs,
    plan: Plan,
    /// Definitions planned already, by their id in the tree; parts also by their file and the
    /// configuration whose solid they take.
    done: HashMap<String, Target>,
    part_of: HashMap<(String, Option<usize>, String), usize>,
    /// The part files placed in several configurations.
    several: HashSet<String>,
    /// What each part file says of its configurations, read once.
    read: HashMap<String, Configs>,
    /// The configurations each part is placed as.
    configurations: HashMap<usize, Vec<String>>,
    open: HashSet<String>,
    names: HashSet<String>,
}

impl Planner<'_> {
    /// A file name of its own; `hint` tells two files of one name apart where it can.
    fn out(&mut self, name: &str, hint: &str, extension: &str) -> String {
        let base = file_name(name);
        let hinted = (!hint.is_empty()).then(|| file_name(&format!("{base} [{hint}]")));
        let names = std::iter::once(base.clone()).chain(hinted).chain((2..).map(|n| format!("{base} ({n})")));
        for n in names {
            let f = format!("{n}.{extension}");
            if self.names.insert(f.to_lowercase()) {
                return f;
            }
        }
        unreachable!("the numbered names never run out")
    }

    fn doc(&mut self, id: &str, extension: &str) -> Doc {
        let m = &self.tree.models[id];
        let name = if m.file.is_empty() { m.name.clone() } else { stem(&m.file) };
        let (file, configuration, source) = (basename(&m.file).to_string(), m.configuration.clone(), (self.find)(&m.file));
        let hint = if extension == "scasm" { configuration.clone() } else { String::new() };
        Doc { out: self.out(&name, &hint, extension), name, source, file, configuration, solid_of: None, undetermined: false, bounds: m.bounds, several: false, fastener: None }
    }

    /// What tells a part's file from others: where it was found, else its saved path.
    fn file_key(&self, saved: &str) -> String {
        (self.find)(saved).map_or_else(|| saved.to_lowercase(), |p| p.to_string_lossy().to_lowercase())
    }

    /// Looks up which part files are placed in several configurations, a screw's sizes.
    fn find_several(&mut self) {
        let mut placed: HashMap<String, HashSet<&str>> = HashMap::new();
        for m in self.tree.models.values().filter(|m| m.doc_type != "ASSEMBLY" && m.id != self.tree.root) {
            placed.entry(self.file_key(&m.file)).or_default().insert(&m.configuration);
        }
        self.several = placed.into_iter().filter(|p| p.1.len() > 1).map(|p| p.0).collect();
    }

    fn part(&mut self, id: &str) -> Target {
        let m = &self.tree.models[id];
        let file = self.file_key(&m.file);
        let source = (self.find)(&m.file);
        let read = self.configs;
        let configs = self.read.entry(file.clone()).or_insert_with(|| source.as_deref().map(read).unwrap_or_default());
        let (solid, several) = (configs.solid_for(&m.configuration), configs.ids.len() > 1);
        // (a file of its own for each configuration whose solid is known; the others share the
        // file's first)
        let split = self.several.contains(&file);
        let fastener = fasteners::convert(&m.configuration, basename(&m.file));
        // a fastener whose solid can't be had gets a file per size, for the library's part
        let own = split && solid.is_none() && fastener.is_some();
        let key = (file, solid.filter(|_| split), if own { m.configuration.clone() } else { String::new() });
        let i = match self.part_of.get(&key) {
            Some(&i) => i,
            None => {
                let mut doc = self.doc(id, "scprt");
                (doc.solid_of, doc.several, doc.fastener) = (solid, several, fastener);
                doc.undetermined = source.is_some() && solid.is_none();
                if split && (solid.is_some() || own) {
                    // (`grommet M8` of grommet.sldprt tells enough; `Default` doesn't)
                    doc.name = if m.configuration.starts_with(&doc.name) { m.configuration.clone() } else { format!("{} [{}]", doc.name, m.configuration) };
                    self.names.remove(&doc.out.to_lowercase());
                    doc.out = self.out(&doc.name, "", "scprt");
                }
                self.plan.parts.push(doc);
                self.part_of.insert(key, self.plan.parts.len() - 1);
                self.plan.parts.len() - 1
            }
        };
        let confs = self.configurations.entry(i).or_default();
        if !confs.contains(&m.configuration) {
            confs.push(m.configuration.clone());
        }
        Target::Part(i)
    }

    /// Plans a definition and everything placed in it. None for one that contains itself or
    /// lies too deep.
    fn add(&mut self, id: &str, depth: usize) -> Option<Target> {
        if let Some(&t) = self.done.get(id) {
            return Some(t);
        }
        let tree = self.tree;
        let m = tree.models.get(id)?;
        if depth > 0 && m.doc_type != "ASSEMBLY" {
            let t = self.part(id);
            self.done.insert(id.into(), t);
            return Some(t);
        }
        if depth > MAX_DEPTH || !self.open.insert(id.into()) {
            return None;
        }
        // (its name is taken before its children's, so the upper files keep the plain names)
        let doc = self.doc(id, "scasm");
        let (mut children, mut unplaced) = (Vec::new(), 0);
        for i in &m.instances {
            let name = format!("{}:{}", i.name, i.number);
            let Some(transform) = placement(&i.transform) else {
                self.plan.notes.push(note("Not placed", &format!("{name} in {}", doc.name), "its transform is not a placement (a mirror or a scale)"));
                unplaced += 1;
                continue;
            };
            match self.add(&i.model, depth + 1) {
                Some(target) => children.push(Child { target, name: name.clone(), transform, hidden: i.hidden || i.suppressed }),
                None => {
                    self.plan.notes.push(note("Not placed", &format!("{name} in {}", doc.name), "its definition is missing, or contains itself"));
                    unplaced += 1;
                }
            }
            if i.suppressed {
                self.plan.notes.push(note("Hidden", &format!("{name} in {}", doc.name), "suppressed in SolidWorks"));
            }
        }
        self.open.remove(id);
        self.plan.assemblies.push(Assembly { doc, children, unplaced });
        let t = Target::Assembly(self.plan.assemblies.len() - 1);
        self.done.insert(id.into(), t);
        Some(t)
    }
}

/// The files an assembly becomes. `find` gives a referenced file by the path SolidWorks saved,
/// `configs` what a part file says of its configurations.
pub fn plan(tree: &Tree, find: &dyn Fn(&str) -> Option<PathBuf>, configs: &dyn Fn(&Path) -> Configs) -> Plan {
    let mut p = Planner { tree, find, configs, several: HashSet::new(), read: HashMap::new(), plan: Plan::default(), done: HashMap::new(), part_of: HashMap::new(), configurations: HashMap::new(), open: HashSet::new(), names: HashSet::new() };
    p.find_several();
    p.add(&tree.root, 0);
    for (i, d) in p.plan.parts.iter().enumerate() {
        if d.source.is_none() {
            p.plan.notes.push(note("Part not found", &d.name, format!("{} isn't in the assembly's folder or below it", d.file)));
        }
        let confs = &p.configurations[&i];
        if confs.len() > 1 {
            p.plan.notes.push(note("One solid for several configurations", &d.name, format!("the part file doesn't tell which solid is each one's; placed as {}", confs.join(", "))));
        }
    }
    p.plan
}

/// A converted part as a part file has it: its features, properties and colours in the design
/// itself, not in a component of it.
fn as_part_file(mut design: Value) -> Value {
    let component = design["components"][0].take();
    for f in design["features"].as_array_mut().into_iter().flatten() {
        f.as_object_mut().map(|f| f.remove("component"));
    }
    design["components"] = json!([]);
    design["occurrences"] = json!([]);
    let own = component["metadata"].as_object().cloned().unwrap_or_default();
    for (k, v) in own {
        match (design["metadata"].get_mut(&k).and_then(Value::as_object_mut), v.as_object()) {
            (Some(into), Some(from)) => into.extend(from.clone()),
            _ => design["metadata"][&k] = v,
        }
    }
    if component["properties"].is_object() {
        design["metadata"][METADATA_KEY]["properties"] = component["properties"].clone();
    }
    design
}

pub struct Options {
    /// Rebuild each part's feature tree where it matches the solid (minutes for some parts).
    pub features: bool,
    /// The longest a part's tree may take before it comes in as its solid instead.
    pub part_time: Option<Duration>,
    /// Take the assemblies' mates as joints.
    pub joints: bool,
    /// How many files are written at once.
    pub jobs: usize,
    /// Write over files of the names this import uses.
    pub overwrite: bool,
}

/// What an import wrote.
#[derive(Debug, Default)]
pub struct Outcome {
    pub top: PathBuf,
    pub parts: usize,
    pub parts_with_features: usize,
    /// Parts written as SolidCraft's own fasteners.
    pub library: usize,
    pub assemblies: usize,
    /// SolidWorks' component patterns in the assemblies written, and those carried over.
    pub patterns: usize,
    pub patterns_taken: usize,
    pub joints: usize,
    /// Parts SolidWorks places anywhere in the top assembly, those that couldn't be carried over
    /// included, and how many of them SolidCraft shows where SolidWorks has them, with all
    /// their bodies.
    pub placements: usize,
    pub matching: usize,
    pub notes: Vec<Note>,
}

impl Outcome {
    pub fn to_json(&self) -> Value {
        json!({"top": self.top.file_name().map(|n| n.to_string_lossy()), "parts": self.parts, "parts_with_features": self.parts_with_features, "library_fasteners": self.library,
               "assemblies": self.assemblies, "joints": self.joints, "patterns": self.patterns, "patterns_taken": self.patterns_taken, "placements": self.placements, "matching": self.matching,
               "notes": self.notes.iter().map(|n| json!({"what": n.what, "subject": n.subject, "why": n.why})).collect::<Vec<_>>()})
    }
}

/// Runs `solidcraft-cli` with command scripts, its files in a folder of its own.
struct Runner {
    cli: PathBuf,
    dir: PathBuf,
    n: AtomicUsize,
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Runner {
    fn new(cli: &Path) -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("sw2sc-linked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Runner { cli: cli.into(), dir, n: AtomicUsize::new(0) })
    }

    /// The commands' replies, in order.
    fn run(&self, input: Option<&Path>, commands: &[Value]) -> Result<Vec<Value>, String> {
        let k = self.n.fetch_add(1, Ordering::Relaxed);
        let (script, reply) = (self.dir.join(format!("{k}.json")), self.dir.join(format!("{k}-reply.json")));
        std::fs::write(&script, json!(commands).to_string()).map_err(|e| e.to_string())?;
        let mut c = Command::new(&self.cli);
        c.arg("run").arg(&script);
        if let Some(i) = input {
            c.arg("--in").arg(i);
        }
        c.args(["--results", "--allow-errors", "--quiet", "--validation", "off", "--json-out"]).arg(&reply);
        let out = c.stdin(Stdio::null()).output().map_err(|e| format!("solidcraft-cli: {e}"))?;
        let got: Option<Value> = std::fs::read(&reply).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let _ = std::fs::remove_file(&script);
        let _ = std::fs::remove_file(&reply);
        let list = got.as_ref().and_then(|g| g.as_array().or_else(|| g["results"].as_array())).cloned().unwrap_or_default();
        if !out.status.success() || list.len() != commands.len() {
            let said = String::from_utf8_lossy(&out.stderr);
            let line = said.lines().find(|l| l.contains("error")).or(said.lines().last()).unwrap_or("no reply");
            return Err(line.chars().take(400).collect());
        }
        Ok(list)
    }
}

/// Runs `work` on each item with `jobs` threads; the results in the items' order.
fn side_by_side<T: Sync, R: Send>(items: &[T], jobs: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..jobs.clamp(1, items.len().max(1)) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                let r = work(item);
                done.lock().unwrap().push((i, r));
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by_key(|d| d.0);
    done.into_iter().map(|d| d.1).collect()
}

/// A part file as written: how many bodies it shows, and whether its feature tree is in it.
#[derive(Default)]
struct PartDone {
    bodies: usize,
    /// Its solid may not be that of the configuration placed: its placements don't count as
    /// matching.
    unsure: bool,
    /// Set when SolidCraft's own fastener was written: where it sits in the SolidWorks part's
    /// frame, `m[column][row]`.
    local: Option<[[f64; 4]; 4]>,
    tree: bool,
    colour: Option<String>,
    notes: Vec<Note>,
}

/// A part's design with its feature tree, checked by the converter against the solid of the
/// configuration `sw` was narrowed to. Where that takes longer than `limit`, or the converter
/// fails on the part, its solid alone, with a note saying so.
fn with_tree(sw: &SwFile, doc: &Doc, limit: Option<Duration>, cli: &Path, notes: &mut Vec<Note>) -> Result<(Value, Report), String> {
    let mut ev = CliEvaluator::new(cli);
    ev.deadline = limit.map(|l| Instant::now() + l);
    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| convert_part(sw, &doc.name, &doc.file, &mut ev)));
    let why = match made {
        // (past the deadline nothing was evaluated any more: what it made then isn't used)
        Ok(made) if !ev.expired() => {
            if let Ok((_, r)) = &made {
                if !r.tree && !r.items.iter().any(|i| i.4 == "tree_mismatch") {
                    notes.push(note("No feature tree", &doc.name, r.summary.clone()));
                }
            }
            return made;
        }
        Ok(_) => format!("rebuilding it took more than {} s", limit.unwrap_or_default().as_secs()),
        Err(_) => "the converter failed while rebuilding it".to_string(),
    };
    notes.push(note("No feature tree", &doc.name, format!("{why}; it comes in as its solid")));
    convert_solid(sw, &doc.name, &doc.file, &mut CliEvaluator::new(cli))
}

/// Writes `doc` as SolidCraft's own fastener, sized by the Toolbox configuration's designation,
/// when it fills the box SolidWorks saved. False when nothing was written.
fn library_part(doc: &Doc, folder: &Path, runner: &Runner, done: &mut PartDone) -> bool {
    let (Some(m), Some(want)) = (&doc.fastener, doc.bounds) else { return false };
    let inspect = json!({"command": "document.inspect", "params": {"measure": true, "bodies": true, "sketch_counts": false, "history": false}});
    let work = runner.dir.join(format!("part-{}.json", runner.n.fetch_add(1, Ordering::Relaxed)));
    let written = (|| -> Result<Option<([[f64; 4]; 4], usize, bool)>, String> {
        // the assembly calls the fastener what SolidWorks did: its configuration is its designation
        let called = doc.configuration.trim();
        let mut insert = m.params();
        insert["name"] = json!(called);
        let r = runner.run(None, &[
            json!({"command": "parts.insert", "params": insert}),
            json!({"command": "component.metadata.set", "params": {"component": called, "part_number": called}}),
            inspect.clone(),
            json!({"command": "file.save_as", "params": {"path": work, "format": "json", "overwrite": true}}),
        ])?;
        let Some(local) = bounds_of(&r[2]["bodies"]).and_then(|have| fasteners::placement(m.family, &have, &want, m.fit)) else { return Ok(None) };
        let saved = std::fs::read(&work).map_err(|e| e.to_string())?;
        let mut design = as_part_file(serde_json::from_slice(&saved).map_err(|e| e.to_string())?);
        design["name"] = json!(doc.name);
        design["metadata"][METADATA_KEY]["configuration"] = json!(doc.configuration);
        std::fs::write(&work, design.to_string()).map_err(|e| e.to_string())?;
        let r = runner.run(Some(&work), &[inspect.clone(), json!({"command": "file.save_as", "params": {"path": folder.join(&doc.out), "overwrite": true}})])?;
        Ok(Some((local, r[0]["bodies"].as_array().map_or(0, Vec::len), refusal(&r[0]["timeline"]).is_some())))
    })();
    let _ = std::fs::remove_file(&work);
    let (local, bodies) = match written {
        Ok(Some((local, bodies, false))) if bodies > 0 => (local, bodies),
        Ok(None) => {
            done.notes.push(note("Library fastener not used", &doc.name, format!("SolidCraft's {} {} isn't the size SolidWorks saved for {}", m.family, m.size, doc.configuration)));
            return false;
        }
        Ok(_) => return false,
        Err(why) => {
            done.notes.push(note("Library fastener not used", &doc.name, why));
            return false;
        }
    };
    (done.bodies, done.tree, done.unsure, done.colour, done.local) = (bodies, true, false, None, Some(local));
    let differs = match (m.fit, m.note) {
        (fasteners::SAME, _) => String::new(),
        (fit, "") => format!(" ({fit})"),
        (fit, why) => format!(" ({fit}: {why})"),
    };
    done.notes.push(note("SolidCraft fastener in place of the part", &doc.name, format!("{}: {} {}{differs}", doc.configuration, m.family, m.size)));
    true
}

/// `a` after `b`, both `m[column][row]`.
fn compose(a: &Value, b: &[[f64; 4]; 4]) -> Value {
    let a = |c: usize, r: usize| a[c][r].as_f64().unwrap_or(0.0);
    json!(std::array::from_fn::<[f64; 4], 4, _>(|c| std::array::from_fn(|r| (0..4).map(|k| a(k, r) * b[c][k]).sum())))
}

fn write_part(doc: &Doc, folder: &Path, options: &Options, runner: &Runner) -> PartDone {
    let mut done = PartDone::default();
    // no file, or no telling which of its solids is this size: the library's fastener is nearer
    if (doc.source.is_none() || doc.undetermined) && library_part(doc, folder, runner, &mut done) {
        return done;
    }
    let Some(source) = &doc.source else { return done };
    // whether the solid is the one of the configuration placed
    let mut own = false;
    let made = SwFile::open(source).map_err(|e| e.to_string()).and_then(|mut sw| {
        own = doc.solid_of.is_some_and(|c| keep_configuration(&mut sw, c));
        if doc.undetermined {
            done.unsure = true;
            done.notes.push(note("Configuration's solid not determined", &doc.name, format!("the part file doesn't tell which of its solids is {}, the configuration placed; its first is used", doc.configuration)));
        }
        let made = if options.features {
            with_tree(&sw, doc, options.part_time, &runner.cli, &mut done.notes)
        } else {
            convert_solid(&sw, &doc.name, &doc.file, &mut CliEvaluator::new(&runner.cli))
        };
        made.map_err(|why| {
            // (a colour, placed as a part without a solid: the finish of what it is placed in)
            let mut one = json!({"components": [{"id": 1, "name": doc.name}], "metadata": {}});
            crate::props::apply(&sw, &mut one, &[], METADATA_KEY);
            done.colour = colour_of(&one["components"][0]);
            why
        })
    });
    let (design, report) = match made {
        Ok(m) => m,
        Err(why) => {
            if done.colour.is_none() {
                done.notes.push(note("Part without geometry", &doc.name, why));
            }
            return done;
        }
    };
    done.tree = report.tree;
    let mut design = as_part_file(design);
    if own {
        design["metadata"][METADATA_KEY]["configuration"] = json!(doc.configuration);
    }
    for (severity, title, _, message, code) in &report.items {
        if severity == "degraded" || ["faces_left_out", "tree_mismatch"].contains(&code.as_str()) {
            done.notes.push(note(title, &doc.name, message.clone()));
        }
    }
    let work = runner.dir.join(format!("part-{}.solidcraft", runner.n.fetch_add(1, Ordering::Relaxed)));
    let saved = std::fs::write(&work, design.to_string()).map_err(|e| e.to_string()).and_then(|_| {
        runner.run(Some(&work), &[
            json!({"command": "document.inspect", "params": {"measure": true, "bodies": true, "sketch_counts": false, "history": false}}),
            json!({"command": "file.save_as", "params": {"path": folder.join(&doc.out), "overwrite": true}}),
        ])
    });
    let _ = std::fs::remove_file(&work);
    match saved {
        Ok(r) => {
            done.bodies = r[0]["bodies"].as_array().map_or(0, Vec::len);
            // SolidCraft can refuse a solid and still save the file, empty or short of a body:
            // that has to be said, or the part just disappears from the assembly
            let refused = refusal(&r[0]["timeline"]);
            if done.bodies == 0 || refused.is_some() {
                done.unsure = true;
                let why = refused.unwrap_or_else(|| "it shows no body".into());
                done.notes.push(note("Part SolidCraft couldn't build", &doc.name, why));
            }
            // the solid against the box SolidWorks saved for the configuration: placements and
            // body counts would be the same with another configuration's solid. Only where the
            // file has several: with one there is nothing to mix up, and the box of an assembly
            // saved before the part was last changed would be reported as a fault
            if let (true, Some(want), Some(have)) = (doc.several, doc.bounds, bounds_of(&r[0]["bodies"])) {
                if !fits(&have, &want) {
                    if library_part(doc, folder, runner, &mut done) {
                        return done;
                    }
                    done.unsure = true;
                    done.notes.push(note("Not the size SolidWorks saved", &doc.name, format!("its solid runs {}, SolidWorks' box for {} {}", spans(&have), doc.configuration, spans(&want))));
                }
            }
        }
        Err(why) => done.notes.push(note("Part not written", &doc.name, why)),
    }
    done
}

/// The first error in the timeline of `document.inspect`'s reply.
fn refusal(timeline: &Value) -> Option<String> {
    timeline.as_array()?.iter().find_map(|f| f["error"].as_str()).map(|e| e.chars().take(400).collect())
}

/// The box around the bodies of `document.inspect`'s reply: the lower corner, then the upper.
fn bounds_of(bodies: &Value) -> Option<[f64; 6]> {
    let mut all: Option<[f64; 6]> = None;
    for b in bodies.as_array()? {
        let corner = |end: &str, k: usize| b["bbox"][end][k].as_f64();
        let one = [corner("min", 0)?, corner("min", 1)?, corner("min", 2)?, corner("max", 0)?, corner("max", 1)?, corner("max", 2)?];
        all = Some(all.map_or(one, |a| std::array::from_fn(|k| if k < 3 { a[k].min(one[k]) } else { a[k].max(one[k]) })));
    }
    all
}

/// Whether a solid's box agrees with the one SolidWorks saved, side by side: a smaller solid of
/// another configuration would lie inside it.
fn fits(have: &[f64; 6], want: &[f64; 6]) -> bool {
    let size = (0..3).map(|k| want[k + 3] - want[k]).fold(0.0, f64::max);
    let tolerance = 0.3 + 0.02 * size;
    (0..6).all(|k| (have[k] - want[k]).abs() <= tolerance)
}

/// Both corners: a solid of the right size can still lie elsewhere.
fn spans(b: &[f64; 6]) -> String {
    format!("from ({:.1}, {:.1}, {:.1}) to ({:.1}, {:.1}, {:.1}) mm", b[0], b[1], b[2], b[3], b[4], b[5])
}

/// The largest difference between two placements' numbers.
fn apart(a: &Value, b: &Value) -> f64 {
    let n = |v: &Value| -> Vec<f64> { v.as_array().into_iter().flatten().flat_map(|c| c.as_array().into_iter().flatten().filter_map(Value::as_f64)).collect() };
    let (a, b) = (n(a), n(b));
    if a.len() != 16 || b.len() != 16 {
        return f64::INFINITY;
    }
    a.iter().zip(&b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max)
}

/// `m[column][row]` as the twelve numbers `component.insert_design` takes, row by row.
fn row_major(m: &Value) -> Vec<Value> {
    (0..3).flat_map(|r| (0..4).map(move |c| m[c][r].clone())).collect()
}

/// An assembly's mates as joints between its own placements, by their names.
#[derive(Default)]
struct Joints {
    joints: Vec<Value>,
    params: Vec<Value>,
    /// The placements joints let move.
    loose: HashSet<String>,
    left_out: Vec<(String, String)>,
}

fn joints_of(source: &Path, name: &str, cli: &Path, part: &dyn Fn(&str) -> Option<PathBuf>) -> Joints {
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
fn matched(wanted: &[(&str, &Value)], found: &[(&str, &Value)]) -> Vec<Option<usize>> {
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

struct Writer<'a> {
    plan: &'a Plan,
    folder: &'a Path,
    runner: &'a Runner,
    parts: &'a [PartDone],
    options: &'a Options,
}

/// An assembly file as written.
#[derive(Default)]
struct AssemblyDone {
    written: bool,
    joints: usize,
    patterns: usize,
    patterns_taken: usize,
    notes: Vec<Note>,
}

/// What an assembly's component patterns add to its saved file.
struct Patterns {
    names: Vec<String>,
    features: Vec<Value>,
    params: Vec<Value>,
    /// The placements the patterns make.
    made: HashSet<i64>,
    next_id: i64,
}

impl Writer<'_> {
    /// What SolidCraft calls the component it links the target's file as: the file's name.
    fn name(&self, t: Target) -> &str {
        let out = self.out(t);
        out.rsplit_once('.').map_or(out, |(name, _)| name)
    }

    fn out(&self, t: Target) -> &str {
        match t {
            Target::Part(i) => &self.plan.parts[i].out,
            Target::Assembly(i) => &self.plan.assemblies[i].doc.out,
        }
    }

    /// The children an assembly file links: those with a file and something in it.
    fn placed<'b>(&self, a: &'b Assembly, full: &[bool]) -> Vec<&'b Child> {
        a.children.iter().filter(|c| match c.target { Target::Part(i) => self.parts[i].bodies > 0, Target::Assembly(i) => full[i] }).collect()
    }

    /// The file of a part placed in the assembly, by the path SolidWorks saved. None where
    /// parts of that name come from different files.
    fn source_of(&self, a: &Assembly, saved: &str) -> Option<PathBuf> {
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

    fn write(&self, index: usize, full: &[bool]) -> AssemblyDone {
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
    fn patterns_of(&self, a: &Assembly, saved: &[u8], children: &[&Child], ids: &[i64], done: &mut AssemblyDone) -> Option<Patterns> {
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
    fn stays(&self, path: &Path, children: &[&Child], ids: &[i64]) -> bool {
        let Ok(r) = self.runner.run(Some(path), &[json!({"command": "component.list", "params": {}})]) else { return false };
        let top: HashMap<i64, &Value> = r[0]["components"][0]["children"].as_array().into_iter().flatten().filter_map(|o| Some((o["id"].as_i64()?, &o["transform"]))).collect();
        children.iter().zip(ids).all(|(c, id)| top.get(id).is_some_and(|t| apart(t, &c.transform) < PLACE_TOL))
    }

    /// Writes into the saved file what its commands don't: the placements' names, which are
    /// held, what is hidden, the assembly's properties and its joints. Returns how many joints.
    #[allow(clippy::too_many_arguments)]
    fn finish(&self, a: &Assembly, path: &Path, saved: &[u8], children: &[&Child], ids: &[i64], full: &[bool], joints: Option<&Joints>, patterns: Option<&Patterns>) -> Result<usize, String> {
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
    fn below(&self, d: &Value, component: i64, a: &Assembly, ids: &[i64], full: &[bool], at: &mut Vec<i64>, names: &mut HashMap<i64, String>, hidden: &mut Vec<Vec<i64>>) {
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
    fn properties(&self, a: &Assembly, d: &mut Value) {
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
    fn compare(&self, list: &Value, full: &[bool], out: &mut Outcome) {
        let comps: HashMap<i64, &Value> = list["components"].as_array().into_iter().flatten().filter_map(|c| Some((c["id"].as_i64()?, c))).collect();
        let top = self.plan.assemblies.len() - 1;
        self.compare_in(&comps, 0, top, "", full, out);
    }

    fn compare_in(&self, comps: &HashMap<i64, &Value>, component: i64, assembly: usize, at: &str, full: &[bool], out: &mut Outcome) {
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

/// How many placements an assembly has with everything in it.
fn placements(plan: &Plan) -> usize {
    let mut n: Vec<usize> = Vec::new();
    for a in &plan.assemblies {
        n.push(a.children.iter().map(|c| 1 + match c.target { Target::Assembly(i) => n[i], _ => 0 }).fold(a.unplaced, usize::saturating_add));
    }
    n.last().copied().unwrap_or(0)
}

/// Imports `source` (a `.sldasm`) into `folder`, its parts looked for below `parts_root`.
/// `say` is told how far it is.
pub fn import(source: &Path, parts_root: &Path, folder: &Path, options: &Options, cli: &Path, say: &(dyn Fn(&str) + Sync)) -> Result<Outcome, String> {
    let sw = SwFile::open(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let tree = tree(&sw).ok_or("the assembly has no component tree")?;
    drop(sw);
    let files = Files::below(parts_root);
    let root_file = tree.models.get(&tree.root).map_or(String::new(), |m| m.file.clone());
    let configs = |p: &Path| SwFile::open(p).map(|sw| Configs::of(&sw)).unwrap_or_default();
    let mut plan = plan(&tree, &|f| files.find(&root_file, f), &configs);
    let top = plan.assemblies.last_mut().ok_or("the assembly has nothing in it")?;
    // (the file asked for, under the name it has now)
    top.doc.source = Some(source.into());
    if placements(&plan) > MAX_PLACEMENTS {
        return Err(format!("more than {MAX_PLACEMENTS} placements: SolidCraft doesn't take a link that large"));
    }
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let folder = &folder.canonicalize().map(plain).map_err(|e| format!("{}: {e}", folder.display()))?;
    if !options.overwrite {
        // nothing is written over: neither files of these names nor among others' files
        if std::fs::read_dir(folder).is_ok_and(|mut d| d.next().is_some()) {
            return Err(format!("{} isn't empty: choose a new folder, or --overwrite", folder.display()));
        }
    }
    let runner = Runner::new(cli)?;
    let mut out = Outcome { notes: std::mem::take(&mut plan.notes), ..Default::default() };
    say(&format!("{} parts, {} assemblies", plan.parts.len(), plan.assemblies.len()));

    let count = AtomicUsize::new(0);
    let mut parts = side_by_side(&plan.parts, options.jobs, |p| {
        let t = Instant::now();
        let r = write_part(p, folder, options, &runner);
        let n = count.fetch_add(1, Ordering::Relaxed) + 1;
        if options.features {
            let got = if r.tree { "feature tree" } else if r.bodies > 0 { "solid only" } else { "no body" };
            say(&format!("part {n} of {}: {}: {got} ({:.0} s)", plan.parts.len(), p.name, t.elapsed().as_secs_f64()));
        } else if n % 10 == 0 || n == plan.parts.len() {
            say(&format!("parts: {n} of {}", plan.parts.len()));
        }
        r
    });
    for p in &mut parts {
        out.notes.append(&mut p.notes);
    }
    // a library fastener has its own frame: its placements turn and move it to the part's
    for c in plan.assemblies.iter_mut().flat_map(|a| &mut a.children) {
        if let Target::Part(i) = c.target {
            if let Some(local) = &parts[i].local {
                c.transform = compose(&c.transform, local);
            }
        }
    }
    out.library = parts.iter().filter(|p| p.local.is_some()).count();
    out.parts = parts.iter().filter(|p| p.bodies > 0).count();
    out.parts_with_features = parts.iter().filter(|p| p.tree).count();

    // the assemblies, level by level: one only links files that are there already
    let mut level = vec![0usize; plan.assemblies.len()];
    for (i, a) in plan.assemblies.iter().enumerate() {
        level[i] = 1 + a.children.iter().filter_map(|c| match c.target { Target::Assembly(j) => Some(level[j]), _ => None }).max().unwrap_or(0);
    }
    let writer = Writer { plan: &plan, folder, runner: &runner, parts: &parts, options };
    let mut full = vec![false; plan.assemblies.len()];
    for l in 1..=level.iter().copied().max().unwrap_or(0) {
        let now: Vec<usize> = (0..level.len()).filter(|&i| level[i] == l).collect();
        let done = side_by_side(&now, options.jobs, |&i| writer.write(i, &full));
        for (i, mut d) in now.into_iter().zip(done) {
            full[i] = d.written;
            out.assemblies += d.written as usize;
            out.joints += d.joints;
            out.patterns += d.patterns;
            out.patterns_taken += d.patterns_taken;
            out.notes.append(&mut d.notes);
        }
        say(&format!("assemblies: {} of {}", out.assemblies, plan.assemblies.len()));
    }
    let last = plan.assemblies.len() - 1;
    if !full[last] {
        return Err(out.notes.last().map_or("the top assembly wasn't written".into(), |n| format!("{}: {} ({})", n.what, n.subject, n.why)));
    }
    out.top = folder.join(&plan.assemblies[last].doc.out);
    say("comparing with SolidWorks");
    let list = runner.run(Some(&out.top), &[json!({"command": "component.list", "params": {}})])?;
    writer.compare(&list[0], &full, &mut out);
    Ok(out)
}

/// A canonical path without the `\\?\` Windows puts before it, which other programs don't take.
fn plain(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if !s.starts_with("UNC\\") => PathBuf::from(s),
        _ => p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::{Instance, Model};

    fn at(x: f64) -> Vec<f64> {
        // (the axes, then the offset in metres, four numbers each)
        vec![1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., x, 0., 0., 1.]
    }

    fn inst(name: &str, number: i64, model: &str, transform: Vec<f64>) -> Instance {
        Instance { name: name.into(), number, model: model.into(), suppressed: false, hidden: false, transform }
    }

    fn model(id: &str, file: &str, conf: (&str, usize), instances: Vec<Instance>) -> Model {
        let doc_type = if file.ends_with("sldasm") { "ASSEMBLY" } else { "PART" };
        Model { id: id.into(), name: file.into(), configuration: conf.0.into(), configuration_id: Some(conf.1), bounds: None, file: format!("X:\\work\\{file}"), doc_type: doc_type.into(), instances }
    }

    fn tree_of(models: Vec<Model>) -> Tree {
        Tree { root: models[0].id.clone(), models: models.into_iter().map(|m| (m.id.clone(), m)).collect() }
    }

    fn found(f: &str) -> Option<PathBuf> {
        Some(PathBuf::from(basename(f)))
    }

    /// A machine of a frame placed once and a wheel placed twice, both with grommets.
    fn machine() -> Tree {
        let mut hidden = inst("grommet", 1, "4", at(0.0));
        hidden.hidden = true;
        tree_of(vec![
            model("1", "machine.sldasm", ("Default", 0), vec![inst("wheel", 1, "2", at(0.1)), inst("wheel", 2, "2", at(0.2)), inst("shim", 1, "3", at(0.0)), inst("grommet", 1, "5", at(0.0))]),
            model("2", "wheel.sldasm", ("Default", 0), vec![hidden, inst("grommet", 2, "4", at(0.3))]),
            model("3", "shim.sldprt", ("Default", 0), vec![]),
            model("4", "grommet.sldprt", ("grommet M8", 1), vec![]),
            model("5", "grommet.sldprt", ("wide", 2), vec![]),
        ])
    }

    fn outs(p: &Plan) -> (Vec<&str>, Vec<&str>) {
        let mut parts: Vec<&str> = p.parts.iter().map(|d| d.out.as_str()).collect();
        parts.sort();
        (parts, p.assemblies.iter().map(|a| a.doc.out.as_str()).collect())
    }

    /// A part file that lists `names` as configurations 0, 1, ... and holds solids of `solids`.
    fn listed(names: &'static [&'static str], solids: &'static [usize]) -> impl Fn(&Path) -> Configs {
        move |_| Configs { ids: names.iter().enumerate().map(|(i, n)| (n.to_string(), i)).collect(), solids: solids.to_vec() }
    }

    const SIZES: &[&str] = &["Default", "grommet M8", "wide"];

    #[test]
    fn a_configuration_s_solid_is_found_by_its_name() {
        // (renumbered since the assembly was saved: the part's own list is the one that holds)
        let part = Configs { ids: vec![("short".into(), 45), ("long".into(), 38)], solids: vec![38, 45] };
        assert_eq!((part.solid_for("short"), part.solid_for("long")), (Some(45), Some(38)));
        // no solid of its own, or a name the part doesn't have: not told
        let part = Configs { ids: vec![("a".into(), 0), ("b".into(), 1)], solids: vec![0] };
        assert_eq!((part.solid_for("a"), part.solid_for("b"), part.solid_for("c")), (Some(0), None, None));
        // one configuration and one solid, whatever it is called
        assert_eq!(Configs { ids: vec![("renamed".into(), 0)], solids: vec![0] }.solid_for("old"), Some(0));
        assert_eq!(Configs { ids: vec![], solids: vec![0, 1] }.solid_for("a"), None);
    }

    #[test]
    fn a_solid_of_another_size_does_not_fit_the_saved_box() {
        let saved = [-2.0, -2.0, 0.0, 2.0, 2.0, 8.0];
        assert!(fits(&saved, &saved) && fits(&[-2.1, -2.0, 0.0, 2.0, 2.0, 8.1], &saved));
        // a longer screw, and a shorter one
        assert!(!fits(&[-2.0, -2.0, 0.0, 2.0, 2.0, 46.0], &saved));
        assert!(!fits(&[-2.0, -2.0, 0.0, 2.0, 2.0, 6.0], &saved));
        let bodies = json!([{"bbox": {"min": [0, 0, 0], "max": [1, 1, 1]}}, {"bbox": {"min": [-1, 0, 0], "max": [0, 2, 1]}}]);
        assert_eq!(bounds_of(&bodies), Some([-1.0, 0.0, 0.0, 1.0, 2.0, 1.0]));
    }

    #[test]
    fn each_file_is_written_once_and_children_come_first() {
        let p = plan(&machine(), &found, &listed(SIZES, &[0, 1, 2]));
        assert_eq!(outs(&p), (vec!["grommet M8.scprt", "grommet [wide].scprt", "shim.scprt"], vec!["wheel.scasm", "machine.scasm"]));
        let names: Vec<&str> = p.assemblies[1].children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["wheel:1", "wheel:2", "shim:1", "grommet:1"]);
        assert_eq!(p.assemblies[1].children[0].target, Target::Assembly(0));
        assert_eq!(p.assemblies[1].children[0].transform[3], json!([100.0, 0.0, 0.0, 1.0]));
        assert!(p.assemblies[0].children[0].hidden && !p.assemblies[0].children[1].hidden);
        assert_eq!(p.notes, []);
        assert_eq!(placements(&p), 8);
    }

    #[test]
    fn configurations_without_a_solid_share_the_files_first() {
        let p = plan(&machine(), &found, &listed(SIZES, &[0]));
        assert_eq!(outs(&p).0, ["grommet.scprt", "shim.scprt"]);
        assert_eq!(p.parts.iter().find(|d| d.name == "grommet").unwrap().solid_of, None);
        assert!(p.parts.iter().find(|d| d.name == "grommet").unwrap().undetermined);
        assert_eq!(p.notes[0].what, "One solid for several configurations");
    }

    #[test]
    fn a_file_name_is_taken_once_whatever_its_case() {
        let mut t = tree_of(vec![
            model("1", "top.sldasm", ("Default", 0), vec![inst("a", 1, "2", at(0.0)), inst("a", 2, "3", at(0.0)), inst("b", 1, "4", at(0.0)), inst("b", 2, "5", at(0.0))]),
            model("2", "a/shim.sldprt", ("Default", 0), vec![]),
            model("3", "b/SHIM.sldprt", ("Default", 0), vec![]),
            model("4", "arm.sldasm", ("short", 0), vec![]),
            model("5", "arm.sldasm", ("long: 2", 1), vec![]),
        ]);
        t.models.get_mut("2").unwrap().file = "X:\\a\\shim.sldprt".into();
        t.models.get_mut("3").unwrap().file = "X:\\b\\SHIM.sldprt".into();
        let p = plan(&t, &|f| Some(PathBuf::from(f)), &listed(&["Default"], &[0]));
        assert_eq!(outs(&p), (vec!["SHIM (2).scprt", "shim.scprt"], vec!["arm.scasm", "arm [long_ 2].scasm", "top.scasm"]));
    }

    #[test]
    fn what_cannot_be_placed_is_said_and_left_out() {
        let mut scaled = at(0.0);
        scaled[0] = -1.0;
        let t = tree_of(vec![
            model("1", "top.sldasm", ("Default", 0), vec![inst("sub", 1, "2", at(0.0)), inst("shim", 1, "3", scaled), inst("gone", 1, "9", at(0.0)), inst("lost", 1, "4", at(0.0))]),
            // (a file that contains itself can't be opened by SolidWorks either, but must not hang)
            model("2", "sub.sldasm", ("Default", 0), vec![inst("top", 1, "1", at(0.0)), inst("sub", 1, "2", at(0.0))]),
            model("3", "shim.sldprt", ("Default", 0), vec![]),
            model("4", "lost.sldprt", ("Default", 0), vec![]),
        ]);
        let p = plan(&t, &|f| (!f.contains("lost")).then(|| PathBuf::from(f)), &listed(&["Default"], &[0]));
        assert_eq!(outs(&p), (vec!["lost.scprt"], vec!["sub.scasm", "top.scasm"]));
        let said: Vec<(&str, &str)> = p.notes.iter().map(|n| (n.what.as_str(), n.subject.as_str())).collect();
        assert_eq!(said, [("Not placed", "top:1 in sub"), ("Not placed", "sub:1 in sub"), ("Not placed", "shim:1 in top"), ("Not placed", "gone:1 in top"), ("Part not found", "lost")]);
    }

    #[test]
    fn file_names_suit_every_system() {
        assert_eq!(file_name("a/b: \"c\"?"), "a_b_ _c__");
        assert_eq!(file_name(" shim. "), "shim");
        assert_eq!(file_name("con"), "_con");
        assert_eq!(file_name("COM1.x"), "_COM1.x");
        assert_eq!(file_name("..."), "unnamed");
        assert_eq!(file_name("Träger 2"), "Träger 2");
    }

    #[test]
    fn placements_are_matched_by_part_and_place_not_by_order() {
        let (p, q) = (placement(&at(0.0)).unwrap(), placement(&at(0.5)).unwrap());
        assert_eq!(matched(&[("grommet", &p), ("grommet", &q), ("grommet", &q), ("bolt", &p)], &[("grommet", &q), ("grommet (2)", &p), ("grommets", &q), ("bolt", &q)]), [Some(1), Some(0), None, None]);
        assert_eq!(row_major(&q), [1.0, 0.0, 0.0, 500.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0].map(|v| json!(v)));
    }

    #[test]
    fn a_part_without_a_body_is_counted_and_not_matching() {
        let plan = plan(&machine(), &found, &listed(SIZES, &[0, 1, 2]));
        // SolidCraft built nothing of the shim; the rest are fine
        let parts: Vec<PartDone> = plan.parts.iter().map(|d| PartDone { bodies: usize::from(d.name != "shim"), ..Default::default() }).collect();
        let runner = Runner { cli: PathBuf::new(), dir: std::env::temp_dir().join("sw2sc-linked-test-none"), n: AtomicUsize::new(0) };
        let options = Options { features: false, part_time: None, joints: false, jobs: 1, overwrite: false };
        let w = Writer { plan: &plan, folder: Path::new("."), runner: &runner, parts: &parts, options: &options };
        let mut out = Outcome::default();
        w.compare(&json!({"components": []}), &[true, true], &mut out);
        assert_eq!((out.placements, out.matching), (placements(&plan) - 2, 0));
        assert!(out.notes.iter().any(|n| n.subject == "shim:1" && n.why == "left out: it has no body"));
        assert_eq!(refusal(&json!([{"error": null}, {"error": "STEP import: no bodies"}])).as_deref(), Some("STEP import: no bodies"));
    }

    #[test]
    fn missing_and_unplaceable_parts_stay_in_the_count() {
        let mut mirrored = at(0.0);
        mirrored[0] = -1.0;
        let t = tree_of(vec![
            model("1", "top.sldasm", ("Default", 0), vec![inst("shim", 1, "2", at(0.0)), inst("shim", 2, "2", mirrored), inst("gone", 1, "9", at(0.0)), inst("lost", 1, "3", at(0.0))]),
            model("2", "shim.sldprt", ("Default", 0), vec![]),
            model("3", "lost.sldprt", ("Default", 0), vec![]),
        ]);
        let plan = plan(&t, &|f| (!f.contains("lost")).then(|| PathBuf::from(f)), &listed(&["Default"], &[0]));
        let parts: Vec<PartDone> = plan.parts.iter().map(|d| PartDone { bodies: usize::from(d.source.is_some()), ..Default::default() }).collect();
        let runner = Runner { cli: PathBuf::new(), dir: std::env::temp_dir().join("sw2sc-linked-test-none"), n: AtomicUsize::new(0) };
        let options = Options { features: false, part_time: None, joints: false, jobs: 1, overwrite: false };
        let w = Writer { plan: &plan, folder: Path::new("."), runner: &runner, parts: &parts, options: &options };
        // the one shim that can be placed is where it belongs
        let list = json!({"components": [
            {"id": 0, "children": [{"component": 1, "transform": placement(&at(0.0)).unwrap()}]},
            {"id": 1, "name": "shim", "bodies": ["a"]}]});
        let mut out = Outcome::default();
        w.compare(&list, &[true], &mut out);
        assert_eq!((out.placements, out.matching), (4, 1));
    }

    #[test]
    fn hidden_placements_are_found_at_every_depth() {
        let plan = plan(&machine(), &found, &listed(SIZES, &[0, 1, 2]));
        let parts: Vec<PartDone> = plan.parts.iter().map(|_| PartDone { bodies: 1, ..Default::default() }).collect();
        let runner = Runner { cli: PathBuf::new(), dir: std::env::temp_dir().join("sw2sc-linked-test-none"), n: AtomicUsize::new(0) };
        let options = Options { features: false, part_time: None, joints: false, jobs: 1, overwrite: false };
        let w = Writer { plan: &plan, folder: Path::new("."), runner: &runner, parts: &parts, options: &options };
        let (p0, p100, p200, p300) = (placement(&at(0.0)).unwrap(), placement(&at(0.1)).unwrap(), placement(&at(0.2)).unwrap(), placement(&at(0.3)).unwrap());
        // as SolidCraft saves it: the wheel's own placements once, numbered its way
        let d = json!({
            "components": [{"id": 1, "name": "wheel"}, {"id": 2, "name": "grommet M8"}, {"id": 3, "name": "shim"}, {"id": 4, "name": "grommet [wide]"}],
            "occurrences": [
                {"id": 10, "component": 1, "parent": 0, "name": "wheel:1", "transform": p100},
                {"id": 11, "component": 2, "parent": 1, "name": "grommet M8:1", "transform": p300},
                {"id": 12, "component": 2, "parent": 1, "name": "grommet M8:2", "transform": p0},
                {"id": 13, "component": 1, "parent": 0, "name": "wheel:2", "transform": p200},
                {"id": 14, "component": 3, "parent": 0, "name": "shim:1", "transform": p0},
                {"id": 15, "component": 4, "parent": 0, "name": "grommet:1", "transform": p0}]});
        let (mut names, mut hidden) = (HashMap::new(), vec![]);
        w.below(&d, 0, &plan.assemblies[1], &[10, 13, 14, 15], &[true, true], &mut vec![], &mut names, &mut hidden);
        assert_eq!(hidden, [[10, 12], [13, 12]]);
        assert_eq!((names[&11].as_str(), names[&12].as_str(), names[&13].as_str()), ("grommet:2", "grommet:1", "wheel:2"));
    }

    #[test]
    fn a_component_is_known_by_its_file_s_name() {
        let t = tree_of(vec![
            model("1", "top.sldasm", ("Default", 0), vec![inst("arm", 1, "2", at(0.0)), inst("arm", 2, "3", at(0.0))]),
            model("2", "arm.sldasm", ("short", 0), vec![]),
            model("3", "arm.sldasm", ("long", 1), vec![]),
        ]);
        let plan = plan(&t, &found, &listed(&[], &[]));
        let runner = Runner { cli: PathBuf::new(), dir: std::env::temp_dir().join("sw2sc-linked-test-none"), n: AtomicUsize::new(0) };
        let options = Options { features: false, part_time: None, joints: false, jobs: 1, overwrite: false };
        let w = Writer { plan: &plan, folder: Path::new("."), runner: &runner, parts: &[], options: &options };
        let names: Vec<&str> = plan.assemblies[2].children.iter().map(|c| w.name(c.target)).collect();
        assert_eq!(names, ["arm", "arm [long]"]);
    }

    #[test]
    fn a_part_file_carries_its_component_s_properties_itself() {
        let d = as_part_file(json!({
            "name": "shim", "metadata": {METADATA_KEY: {"converter": "x"}, "part_number": "P-1"},
            "components": [{"id": 1, "name": "shim", "parent": 0, "metadata": {METADATA_KEY: {"file": "shim.sldprt"}, "description": "a shim"}, "properties": {"Weight": "2 kg"}}],
            "occurrences": [{"id": 2}], "features": [{"id": 3, "component": 1, "type": "import"}]}));
        assert_eq!(d["features"], json!([{"id": 3, "type": "import"}]));
        assert_eq!((&d["components"], &d["occurrences"]), (&json!([]), &json!([])));
        assert_eq!(d["metadata"], json!({METADATA_KEY: {"converter": "x", "file": "shim.sldprt", "properties": {"Weight": "2 kg"}}, "part_number": "P-1", "description": "a shim"}));
    }

    #[test]
    fn work_side_by_side_keeps_the_order() {
        let n: Vec<usize> = (0..50).collect();
        assert_eq!(side_by_side(&n, 4, |i| i * 2), n.iter().map(|i| i * 2).collect::<Vec<_>>());
        assert_eq!(side_by_side(&Vec::<usize>::new(), 4, |i| *i), Vec::<usize>::new());
    }
}
