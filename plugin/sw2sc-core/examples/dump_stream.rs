//! Lists a SolidWorks file's streams, prints one as text, or writes it as it is to OUT:
//! `dump_stream FILE [STREAM [OUT]]`.
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let sw = sw2sc_core::swfile::SwFile::open(Path::new(&args[1])).expect("open");
    match args.get(2) {
        None => {
            for (k, v) in &sw.streams {
                println!("{k}\t{}", v.len());
            }
        }
        Some(name) if args.len() > 3 => std::fs::write(&args[3], sw.get(&[name.as_str()]).unwrap_or(&[])).expect("write"),
        Some(name) => match sw.xml(name) {
            Some(t) => println!("{t}"),
            None => println!("{}", String::from_utf8_lossy(sw.get(&[name.as_str()]).unwrap_or(&[]))),
        },
    }
}
