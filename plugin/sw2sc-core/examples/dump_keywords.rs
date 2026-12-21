//! Prints a part's KeyWords XML (the feature and dimension list SolidWorks keeps), and with
//! `--stream NAME OUT` writes one raw stream to a file, for studying a feature's records.
//! Its output names the part's features: keep it out of commits and issues.
use sw2sc_core::swfile::SwFile;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: dump_keywords PART [--stream NAME OUT] [--list]");
        return;
    }
    let sw = match SwFile::open(std::path::Path::new(&args[0])) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{}", e.0);
            std::process::exit(1);
        }
    };
    if args.get(1).map(|s| s.as_str()) == Some("--list") {
        for (k, v) in &sw.streams {
            println!("{:>9}  {}", v.len(), k);
        }
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("--stream") {
        let (name, out) = (&args[2], &args[3]);
        match sw.streams.get(name) {
            Some(b) => std::fs::write(out, b).expect("write"),
            None => eprintln!("no stream {name}"),
        }
        return;
    }
    println!("{}", sw.xml("swXmlContents/KeyWords").unwrap_or_default());
}
