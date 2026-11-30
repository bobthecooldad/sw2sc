//! Prints the design of just the 3D-placed hole features, to compare with the Python's
//! `features.design` on the same filtered list.
use std::collections::HashMap;

use serde_json::json;
use sw2sc_core::design::{design, Choices, Picks};
use sw2sc_core::features::read;
use sw2sc_core::swfile::SwFile;

fn main() {
    for p in std::env::args().skip(1) {
        let sw = SwFile::open(std::path::Path::new(&p)).unwrap();
        let Some(mut fs) = read(&sw) else { continue };
        fs.retain(|f| !f.hole_axes.is_empty());
        let d = design("t", &mut fs, &Choices::new(), &HashMap::new(), true, &Picks::new(), None);
        println!("{}", json!(d));
    }
}
