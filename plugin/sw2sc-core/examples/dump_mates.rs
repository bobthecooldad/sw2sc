//! Prints an assembly's mates as `mates::read` reads them, one per line:
//! dump_mates ASSEMBLY. Its output names the assembly's components: keep it out of commits.
use sw2sc_core::mates::{aligned, offset, read};
use sw2sc_core::swfile::SwFile;

fn main() {
    let p = std::env::args().nth(1).expect("an assembly");
    let sw = SwFile::open(std::path::Path::new(&p)).expect("assembly");
    for m in read(&sw) {
        let e = &m.entities;
        let rel = if e.len() == 2 && e[0].kind == "plane" && e[1].kind == "plane" {
            format!("  offset {:.3} mm, {}", offset(&e[0], &e[1]), if aligned(&e[0], &e[1]) { "aligned" } else { "opposed" })
        } else {
            String::new()
        };
        println!("{} ({}){}{}", m.name, m.kind, rel, m.value.map_or(String::new(), |v| format!("  value {v:.3}")));
        // (SW2SC_MATE_CLASSES=1: the classes of its records too, where it names fewer than two)
        if e.len() != 2 && std::env::var("SW2SC_MATE_CLASSES").is_ok() {
            println!("  @ {}", m.instances.join(" | "));
            println!("  ~ {}", m.classes.iter().filter(|c| !c.starts_with("pre")).cloned().collect::<Vec<_>>().join(" "));
        }
        for x in e {
            let f = |v: [f64; 3]| format!("({:.3}, {:.3}, {:.3})", v[0], v[1], v[2]);
            println!(
                "    {} {} {} {}{}  [{}]",
                x.kind,
                x.component.as_deref().unwrap_or("?"),
                f(x.point),
                f(x.dir),
                x.radius.map_or(String::new(), |r| format!(" r {r:.3}")),
                x.face.as_deref().unwrap_or("?")
            );
        }
    }
}
