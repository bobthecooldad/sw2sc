//! Converts one part as the plugin does (solidcraft-cli standing in for the host) and prints the
//! import report: convert_one PART.SLDPRT [--design-out DESIGN.solidcraft | DESIGN.solidcraft] [--keep-tree]
use sw2sc_core::cli::CliEvaluator;
use sw2sc_core::convert::convert_part;
use sw2sc_core::swfile::SwFile;

fn main() {
    // the rebuild search recurses once per feature; a main thread's stack is too small for a long tree
    std::thread::Builder::new().stack_size(64 << 20).spawn(run).expect("a thread").join().expect("the conversion");
}

fn run() {
    sw2sc_core::verify::CLOSE_ROUNDS.store(std::env::var_os("SW2SC_CLOSE_ROUNDS").is_some(), std::sync::atomic::Ordering::Relaxed);
    let mut args = std::env::args().skip(1);
    let p = args.next().expect("a part");
    let mut design_out = None;
    let mut keep_tree = false;
    while let Some(arg) = args.next() {
        if arg == "--keep-tree" {
            keep_tree = true;
        } else if arg == "--design-out" {
            design_out = args.next();
        } else if design_out.is_none() {
            // the design file given on its own
            design_out = Some(arg);
        }
    }
    let path = std::path::Path::new(&p);
    let name = path.file_stem().unwrap().to_string_lossy().to_string();
    let file = path.file_name().unwrap().to_string_lossy().to_string();
    let mut ev = CliEvaluator::find().expect("solidcraft-cli");
    ev.keep_partial = keep_tree;
    let sw = SwFile::open(path).unwrap();
    match convert_part(&sw, &name, &file, &mut ev) {
        Ok((d, rep)) => {
            if let Some(out) = design_out {
                std::fs::write(out, serde_json::to_vec(&d).unwrap()).expect("write the design");
            }
            println!("{}", serde_json::to_string_pretty(&rep.to_json()).unwrap());
        }
        Err(e) => println!("error: {e}"),
    }
}
