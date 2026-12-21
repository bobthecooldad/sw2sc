//! Converts one assembly as the plugin does, its parts found by name in its folder and below:
//! convert_asm ASSEMBLY.SLDASM DESIGN.json (prints the import report).
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use sw2sc_core::assembly::{basename, convert_assembly};
use sw2sc_core::swfile::SwFile;

fn index(dir: &Path, out: &mut HashMap<String, PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            index(&p, out);
        } else if let Some(n) = p.file_name() {
            out.entry(n.to_string_lossy().to_lowercase()).or_insert(p);
        }
    }
}

fn main() {
    let t0 = std::time::Instant::now();
    let a: Vec<String> = std::env::args().collect();
    let path = Path::new(&a[1]);
    let mut files = HashMap::new();
    // (SW2SC_PARTS_ROOT=DIR: parts are looked for below DIR instead of the assembly's folder)
    let root = std::env::var("SW2SC_PARTS_ROOT").map(std::path::PathBuf::from).unwrap_or_else(|_| path.parent().unwrap().to_path_buf());
    index(&root, &mut files);
    let sw = SwFile::open(path).expect("assembly");
    let name = path.file_stem().unwrap().to_string_lossy().to_string();
    // (as the plugin: the saved path below the assembly's folder first, then the saved path's
    // ends, then the name anywhere below; SW2SC_TRACE prints where a name alone would differ)
    let root_file = sw2sc_core::assembly::tree(&sw).and_then(|t| t.models.get(&t.root).map(|m| m.file.clone())).unwrap_or_default();
    let trace = std::env::var("SW2SC_TRACE").is_ok();
    let mut open = |p: &str| {
        let by_name = files.get(&basename(p).to_lowercase()).cloned();
        let ways = sw2sc_core::assembly::lookup_paths(&root_file, p);
        let found = ways[..ways.len() - 1].iter().map(|r| root.join(r)).find(|f| f.is_file()).or(by_name.clone());
        if trace && found != by_name {
            eprintln!("trace: {} found at its saved path, not {}", basename(p), by_name.as_ref().map_or("-".into(), |f| f.display().to_string()));
        }
        // (SW2SC_OPENED: each file read, by the name the assembly gives it, to convert the parts alone)
        if std::env::var("SW2SC_OPENED").is_ok() {
            if let Some(f) = &found {
                eprintln!("opened: {}\t{}", p, f.display());
            }
        }
        found.and_then(|f| SwFile::open(&f).ok())
    };
    let conv = convert_assembly(&sw, &name, &mut open);
    eprintln!("time: parts read {:.0} s", t0.elapsed().as_secs_f64());
    match conv {
        Ok((mut d, rep)) => {
            let mut ev = sw2sc_core::cli::CliEvaluator::find().expect("solidcraft-cli");
            let (pats, pleft) = sw2sc_core::assembly::add_patterns(&sw, &mut d, &mut ev);
            eprintln!("patterns: {pats:?}, left {pleft:?}");
            eprintln!("time: patterns {:.0} s", t0.elapsed().as_secs_f64());
            let (taken, skipped) = sw2sc_core::assembly::add_joints(&sw, &mut d, &mut ev, &mut open);
            eprintln!("joints: {taken} taken");
            eprintln!("time: joints {:.0} s", t0.elapsed().as_secs_f64());
            for (m, why) in &skipped {
                eprintln!("  left out {m}: {why}");
            }
            std::fs::write(&a[2], serde_json::to_vec_pretty(&d).unwrap()).expect("write");
            println!("{}", serde_json::to_string_pretty(&rep.to_json()).unwrap());
        }
        Err(e) => println!("error: {e}"),
    }
}
