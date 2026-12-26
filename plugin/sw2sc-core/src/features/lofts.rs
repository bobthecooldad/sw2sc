//! A loft's sections and guide curves: the sketches its records name, in the order written.

use crate::archive::Record;
use super::Feature;

/// The sketches (feature ids among `sketches`) a loft's records name: its profiles, in the order
/// it goes through them, and those its guide curves are drawn in. Each profile and guide record
/// (`moCompProfile_c`) holds its sketch's id after 12 zero bytes; the guides follow the first
/// `moWireContact_c`.
pub fn read_loft(b: &[u8], recs: &[Record], start: usize, end: usize, sketches: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let (mut sections, mut guides) = (Vec::new(), Vec::new());
    let own: Vec<&Record> = recs.iter().filter(|r| r.offset > start && r.offset < end).collect();
    let mut wired = false;
    for (i, r) in own.iter().enumerate() {
        wired |= r.cls == "moWireContact_c";
        if r.cls != "moCompProfile_c" {
            continue;
        }
        let stop = own[i + 1..]
            .iter()
            .find(|x| matches!(x.cls.as_str(), "moCompProfile_c" | "moGeneralCurveRef_w" | "moWireContact_c"))
            .map_or(end, |x| x.offset)
            .min(b.len());
        let named = b[r.offset.min(stop)..stop].windows(16).find_map(|w| {
            let id = u32::from_le_bytes([w[12], w[13], w[14], w[15]]);
            (w[..12].iter().all(|&x| x == 0) && sketches.contains(&id)).then_some(id)
        });
        let Some(id) = named else { continue };
        if !wired {
            sections.push(id);
        } else if !guides.contains(&id) && !sections.contains(&id) {
            guides.push(id);
        }
    }
    (sections, guides)
}

/// A guide curve touches every profile, so a profile sketch with more than one plane read is on
/// the one that puts most of its corners on the guides' ends: that one is tried first.
pub fn planes_on_guides(feats: &mut [Feature], sections: &[String], guides: &[String]) {
    let ends: Vec<[f64; 3]> = feats.iter().filter(|f| guides.contains(&f.name)).filter_map(|f| f.sketch.as_ref())
        .flat_map(|s| s.spatial_lines.iter().flat_map(|l| [l.1, l.2])).collect();
    for f in feats.iter_mut().filter(|f| sections.contains(&f.name)) {
        let Some(sk) = f.sketch.as_mut() else { continue };
        let corners: Vec<(f64, f64)> = sk.lines.iter().flat_map(|l| [l.0, l.1])
            .filter_map(|k| sk.points.get(&k).map(|p| (p.0, p.1))).collect();
        let on = |p: &(([[f64; 3]; 3], [f64; 3]), String)| {
            let ([x, y, _], o) = p.0;
            corners.iter().filter(|c| {
                let at = [0, 1, 2].map(|k| o[k] + c.0 * x[k] + c.1 * y[k]);
                ends.iter().any(|e| (0..3).all(|k| (e[k] - at[k]).abs() < 1e-7))
            }).count()
        };
        // (the first of those with the most)
        let best = (0..sk.planes.len()).rev().max_by_key(|&i| on(&sk.planes[i]));
        if let Some(i) = best.filter(|&i| on(&sk.planes[i]) > 0) {
            let plane = sk.planes.remove(i);
            sk.planes.insert(0, plane);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(offset: usize, cls: &str) -> Record {
        Record { offset, number: 0, cls: cls.into(), new_class: false }
    }

    #[test]
    fn profiles_and_guides_are_the_sketches_the_records_name() {
        let mut b = vec![0u8; 400];
        for (at, sketch) in [(40, 7u32), (100, 9), (200, 11), (260, 7)] {
            b[at + 12..at + 16].copy_from_slice(&sketch.to_le_bytes());
        }
        let recs = [rec(40, "moCompProfile_c"), rec(100, "moCompProfile_c"), rec(160, "moWireContact_c"),
                    rec(200, "moCompProfile_c"), rec(260, "moCompProfile_c")];
        assert_eq!(read_loft(&b, &recs, 0, 400, &[7, 9, 11]), (vec![7, 9], vec![11]));
    }
}
