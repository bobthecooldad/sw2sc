use sw2sc_core::features::read;
use sw2sc_core::swfile::SwFile;
fn main() {
    for p in std::env::args().skip(1) {
        let sw = SwFile::open(std::path::Path::new(&p)).unwrap();
        for f in read(&sw).unwrap_or_default() {
            if let Some(sk) = &f.sketch {
                let mut keys: Vec<_> = sk.srec_geom.iter().map(|(k, v)| format!("{:?}->{:?}", k, v)).collect();
                keys.sort();
                println!("{} {}: {}", f.name, sk.srec_geom.len(), keys.join(" "));
            }
        }
    }
}
