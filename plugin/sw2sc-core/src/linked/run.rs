use super::*;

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
pub(super) struct Runner {
    pub(super) cli: PathBuf,
    pub(super) dir: PathBuf,
    pub(super) n: AtomicUsize,
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Runner {
    pub(super) fn new(cli: &Path) -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("sw2sc-linked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Runner { cli: cli.into(), dir, n: AtomicUsize::new(0) })
    }

    /// The commands' replies, in order.
    pub(super) fn run(&self, input: Option<&Path>, commands: &[Value]) -> Result<Vec<Value>, String> {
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
pub(super) fn side_by_side<T: Sync, R: Send>(items: &[T], jobs: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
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
pub(super) struct PartDone {
    pub(super) bodies: usize,
    /// Its solid may not be that of the configuration placed: its placements don't count as
    /// matching.
    pub(super) unsure: bool,
    /// Set when SolidCraft's own fastener was written: where it sits in the SolidWorks part's
    /// frame, `m[column][row]`.
    pub(super) local: Option<[[f64; 4]; 4]>,
    pub(super) tree: bool,
    pub(super) colour: Option<String>,
    pub(super) notes: Vec<Note>,
}

/// A part's design with its feature tree, checked by the converter against the solid of the
/// configuration `sw` was narrowed to. Where that takes longer than `limit`, or the converter
/// fails on the part, its solid alone, with a note saying so.
pub(super) fn with_tree(sw: &SwFile, doc: &Doc, limit: Option<Duration>, cli: &Path, notes: &mut Vec<Note>) -> Result<(Value, Report), String> {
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
pub(super) fn library_part(doc: &Doc, folder: &Path, runner: &Runner, done: &mut PartDone) -> bool {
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
