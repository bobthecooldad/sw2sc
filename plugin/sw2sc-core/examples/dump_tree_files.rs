//! Prints the files an assembly's tree names (the root's first) and, for each one saved outside
//! the root's folder, the first of its path ends found below the assembly's folder:
//! dump_tree_files ASSEMBLY.SLDASM. Its output names private paths: keep it out of commits.
use sw2sc_core::assembly::{assembly_stream, saved_path_ends, tree};
use sw2sc_core::swfile::SwFile;

fn main() {
    let p = std::env::args().nth(1).expect("an assembly");
    let dir = std::path::Path::new(&p).parent().expect("a folder").to_path_buf();
    let bytes = std::fs::read(&p).expect("read");
    let sw = SwFile::from_bytes_only(&p, &bytes, &assembly_stream).expect("open");
    let t = tree(&sw).expect("tree");
    let root = t.models.get(&t.root).map(|m| m.file.clone()).unwrap_or_default();
    println!("root: {root}");
    let root_dir = root.rsplit_once(['\\', '/']).map_or(String::new(), |(d, _)| d.to_lowercase());
    for m in t.models.values() {
        if !root_dir.is_empty() && m.file.to_lowercase().starts_with(&format!("{root_dir}\\")) {
            continue;
        }
        let hit = saved_path_ends(&m.file).into_iter().find(|e| dir.join(e).is_file());
        println!("{}  ->  {}", m.file, hit.unwrap_or_else(|| "-".into()));
    }
}
