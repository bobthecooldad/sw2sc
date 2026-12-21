//! Prints the records of a part's feature stream with their numbers, as the reader counts them:
//! dump_records PART [FROM [TO]] (stream offsets). For finding where the count drifts.
//! Its output names the part's classes only, but keep it out of commits and issues all the same.
use sw2sc_core::archive::records;
use sw2sc_core::swfile::SwFile;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.is_empty() {
        eprintln!("usage: dump_records PART [FROM [TO]]");
        return;
    }
    let sw = SwFile::open(std::path::Path::new(&a[0])).expect("part");
    let from: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let to: usize = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(usize::MAX);
    // (SW2SC_STREAM=SUFFIX: another stream, such as an assembly's `-MatesList`)
    let suffix = std::env::var("SW2SC_STREAM").unwrap_or_else(|_| "-ResolvedFeatures".into());
    let Some((name, stream)) = sw.streams.iter().find(|(k, _)| k.ends_with(suffix.as_str())) else {
        eprintln!("no feature stream");
        return;
    };
    eprintln!("{name}");
    // (SW2SC_SAVE_STREAM=FILE: also writes the stream there, to look at its bytes)
    if let Ok(out) = std::env::var("SW2SC_SAVE_STREAM") {
        std::fs::write(out, stream).expect("write the stream");
    }
    // (SW2SC_NO_RESYNC=1: the count as it runs, without the corrections for drift)
    let resync = std::env::var("SW2SC_NO_RESYNC").is_err();
    // (columns: offset, number, the tag as written in the stream, class)
    for r in records(stream, None, None, resync) {
        if r.offset >= from && r.offset <= to {
            let tag = if r.new_class { 0xFFFF } else { u16::from_le_bytes([stream[r.offset], stream[r.offset + 1]]) };
            println!("{:>8}  {:>5}  0x{:04X}  {}{}", r.offset, r.number, tag, r.cls, if r.new_class { "  (new)" } else { "" });
        }
    }
}
