use super::*;

/// How many placements an assembly has with everything in it.
pub(super) fn placements(plan: &Plan) -> usize {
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
pub(super) fn plain(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if !s.starts_with("UNC\\") => PathBuf::from(s),
        _ => p,
    }
}
