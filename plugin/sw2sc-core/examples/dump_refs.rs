//! Prints the face references a feature's records hold (its own and those of the bends and
//! sketches written after it): dump_refs PART FEATURE. For studying which faces a feature names.
//! Its output names the part's features: keep it out of commits and issues.
use sw2sc_core::features::read::feature_refs;
use sw2sc_core::swfile::SwFile;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 2 {
        eprintln!("usage: dump_refs PART FEATURE");
        return;
    }
    let sw = SwFile::open(std::path::Path::new(&a[0])).expect("part");
    for (cls, fid, v, at) in feature_refs(&sw, &a[1]) {
        println!("{at:>8}  {cls:<32} feature {fid:>5}  value {v}");
    }
}
