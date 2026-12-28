//! `sw2sc-linked`: a SolidWorks assembly as a folder of linked SolidCraft files.

use std::path::{Path, PathBuf};
use std::time::Instant;

use sw2sc_core::cli::CliEvaluator;
use sw2sc_core::linked::{import, Options};

const USAGE: &str = "usage: sw2sc-linked ASSEMBLY.SLDASM [FOLDER] [options]

Writes one .scprt per part and one .scasm per assembly into FOLDER (default: a new folder
named after the assembly, beside it). Open the .scasm named after the assembly in SolidCraft.

  --features       rebuild the parts' feature trees where they match (can take hours)
  --no-joints      place the parts only, without the mates as joints
  --parts-root DIR look for the parts below DIR instead of the assembly's folder
  --jobs N         files written at once (default 4)
  --overwrite      write into a folder that has files in it, over those of the same names";

fn main() {
    let mut args = std::env::args_os().skip(1);
    let (mut paths, mut parts_root): (Vec<PathBuf>, Option<PathBuf>) = (vec![], None);
    let mut o = Options { features: false, joints: true, jobs: 4, overwrite: false };
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--features") => o.features = true,
            Some("--no-joints") => o.joints = false,
            Some("--overwrite") => o.overwrite = true,
            Some("--parts-root") => parts_root = Some(args.next().unwrap_or_else(|| stop(USAGE)).into()),
            Some("--jobs") => o.jobs = args.next().and_then(|n| n.to_str()?.parse().ok()).filter(|n| *n > 0).unwrap_or_else(|| stop(USAGE)),
            Some(s) if s.starts_with('-') => stop(USAGE),
            _ => paths.push(a.into()),
        }
    }
    let (source, folder) = match paths.as_slice() {
        [s] => (s.clone(), s.with_file_name(format!("{} (SolidCraft)", s.file_stem().unwrap_or_default().to_string_lossy()))),
        [s, f] => (s.clone(), f.clone()),
        _ => stop(USAGE),
    };
    let Some(ev) = CliEvaluator::find() else { stop("solidcraft-cli not found: install SolidCraft, or set SOLIDCRAFT_CLI") };
    let beside = source.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf();
    let t = Instant::now();
    let say = |s: &str| eprintln!("[{:4.0} s] {s}", t.elapsed().as_secs_f64());
    let out = import(&source, &parts_root.unwrap_or(beside), &folder, &o, &ev.cli, &say).unwrap_or_else(|e| stop(&format!("error: {e}")));
    let report = folder.join("import-report.json");
    if let Err(e) = std::fs::write(&report, serde_json::to_vec_pretty(&out.to_json()).unwrap_or_default()) {
        eprintln!("{}: {e}", report.display());
    }
    println!("{} parts ({} with their features), {} assemblies, {} joints", out.parts, out.parts_with_features, out.assemblies, out.joints);
    println!("{} of {} placed parts are where SolidWorks has them", out.matching, out.placements);
    println!("{} notes in {}", out.notes.len(), report.display());
    println!("open: {}", out.top.display());
    if out.matching != out.placements {
        std::process::exit(2);
    }
}

fn stop(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(1)
}
