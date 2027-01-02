use super::*;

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

pub(super) fn note(what: &str, subject: &str, why: impl Into<String>) -> Note {
    Note { what: what.into(), subject: subject.into(), why: why.into() }
}

/// A file name Windows, macOS and Linux all take.
pub(super) fn file_name(name: &str) -> String {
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

pub(super) struct Planner<'a> {
    pub(super) tree: &'a Tree,
    pub(super) find: &'a dyn Fn(&str) -> Option<PathBuf>,
    pub(super) configs: &'a dyn Fn(&Path) -> Configs,
    pub(super) plan: Plan,
    /// Definitions planned already, by their id in the tree; parts also by their file and the
    /// configuration whose solid they take.
    pub(super) done: HashMap<String, Target>,
    pub(super) part_of: HashMap<(String, Option<usize>, String), usize>,
    /// The part files placed in several configurations.
    pub(super) several: HashSet<String>,
    /// What each part file says of its configurations, read once.
    pub(super) read: HashMap<String, Configs>,
    /// The configurations each part is placed as.
    pub(super) configurations: HashMap<usize, Vec<String>>,
    pub(super) open: HashSet<String>,
    pub(super) names: HashSet<String>,
}

impl Planner<'_> {
    /// A file name of its own; `hint` tells two files of one name apart where it can.
    pub(super) fn out(&mut self, name: &str, hint: &str, extension: &str) -> String {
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

    pub(super) fn doc(&mut self, id: &str, extension: &str) -> Doc {
        let m = &self.tree.models[id];
        let name = if m.file.is_empty() { m.name.clone() } else { stem(&m.file) };
        let (file, configuration, source) = (basename(&m.file).to_string(), m.configuration.clone(), (self.find)(&m.file));
        let hint = if extension == "scasm" { configuration.clone() } else { String::new() };
        Doc { out: self.out(&name, &hint, extension), name, source, file, configuration, solid_of: None, undetermined: false, bounds: m.bounds, several: false, fastener: None }
    }

    /// What tells a part's file from others: where it was found, else its saved path.
    pub(super) fn file_key(&self, saved: &str) -> String {
        (self.find)(saved).map_or_else(|| saved.to_lowercase(), |p| p.to_string_lossy().to_lowercase())
    }

    /// Looks up which part files are placed in several configurations, a screw's sizes.
    pub(super) fn find_several(&mut self) {
        let mut placed: HashMap<String, HashSet<&str>> = HashMap::new();
        for m in self.tree.models.values().filter(|m| m.doc_type != "ASSEMBLY" && m.id != self.tree.root) {
            placed.entry(self.file_key(&m.file)).or_default().insert(&m.configuration);
        }
        self.several = placed.into_iter().filter(|p| p.1.len() > 1).map(|p| p.0).collect();
    }

    pub(super) fn part(&mut self, id: &str) -> Target {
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
    pub(super) fn add(&mut self, id: &str, depth: usize) -> Option<Target> {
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
pub(super) fn as_part_file(mut design: Value) -> Value {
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
