//! A loft's sections and guide curves: the sketches its records name, in the order written.

use crate::archive::Record;
use super::Feature;

/// The sketches (feature ids among `sketches`) a loft's records name: its profiles, in the order
/// it goes through them, and those its guide curves are drawn in. Each profile and guide record
/// (`moCompProfile_c`) holds its sketch's id after 12 zero bytes; the guides follow the first
/// `moWireContact_c`.
///
/// A boundary boss or cut (`boundary`) is read as a loft between its profiles: its records name a
/// sketch after four 0xFF and eight zero bytes, and a contact record comes before the first.
pub fn read_loft(b: &[u8], recs: &[Record], start: usize, end: usize, sketches: &[u32], boundary: bool) -> (Vec<u32>, Vec<u32>) {
    let (mut sections, mut guides) = (Vec::new(), Vec::new());
    let own: Vec<&Record> = recs.iter().filter(|r| r.offset > start && r.offset < end).collect();
    let mut wired = false;
    for (i, r) in own.iter().enumerate() {
        wired |= r.cls == "moWireContact_c" && !boundary;
        if r.cls != "moCompProfile_c" {
            continue;
        }
        let stop = own[i + 1..]
            .iter()
            .find(|x| matches!(x.cls.as_str(), "moCompProfile_c" | "moGeneralCurveRef_w" | "moWireContact_c"))
            .map_or(end, |x| x.offset)
            .min(b.len());
        // (a later profile may follow as a back reference, so one record can name several)
        let named = b[r.offset.min(stop)..stop].windows(16).filter_map(|w| {
            let id = u32::from_le_bytes([w[12], w[13], w[14], w[15]]);
            let lead = if boundary { w[..4].iter().all(|&x| x == 0xFF) } else { w[..4].iter().all(|&x| x == 0) };
            (lead && w[4..12].iter().all(|&x| x == 0) && sketches.contains(&id)).then_some(id)
        });
        for id in named {
            if !sections.contains(&id) && !guides.contains(&id) {
                if wired { guides.push(id) } else { sections.push(id) }
            }
        }
    }
    (sections, guides)
}

/// The records of a loft's profiles that are faces of the body (`moCompFace_c`, each holding the
/// face's reference first, then its borders'): those after its first profile record. Returns where
/// each starts and ends.
pub fn face_profiles(recs: &[Record], start: usize, end: usize) -> Vec<(usize, usize)> {
    let own: Vec<&Record> = recs.iter().filter(|r| r.offset > start && r.offset < end).collect();
    let mut profiled = false;
    let mut out = Vec::new();
    for (i, r) in own.iter().enumerate() {
        profiled |= r.cls == "moCompProfile_c";
        if profiled && r.cls == "moCompFace_c" {
            let stop = own[i + 1..]
                .iter()
                .find(|x| matches!(x.cls.as_str(), "moCompProfile_c" | "moCompFace_c" | "moProfileFeature_c"))
                .map_or(end, |x| x.offset);
            out.push((r.offset, stop));
        }
    }
    out
}

/// The one sketch a loft's span names after 12 zero bytes, where no profile record is read.
pub fn named_sketch(b: &[u8], start: usize, end: usize, sketches: &[u32]) -> Option<u32> {
    let mut out = Vec::new();
    for w in b[start.min(b.len())..end.min(b.len())].windows(16) {
        let id = u32::from_le_bytes([w[12], w[13], w[14], w[15]]);
        if w[..12].iter().all(|&x| x == 0) && sketches.contains(&id) && !out.contains(&id) {
            out.push(id);
        }
    }
    (out.len() == 1).then(|| out[0])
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
        assert_eq!(read_loft(&b, &recs, 0, 400, &[7, 9, 11], false), (vec![7, 9], vec![11]));
    }

    #[test]
    fn a_span_naming_one_sketch_gives_it() {
        let mut b = vec![0u8; 200];
        b[62] = 7;
        assert_eq!(named_sketch(&b, 0, 200, &[7, 9]), Some(7));
        b[122] = 9;
        assert_eq!(named_sketch(&b, 0, 200, &[7, 9]), None);
    }

    #[test]
    fn faces_after_the_first_profile_are_profiles() {
        let recs = [rec(10, "moCompFace_c"), rec(40, "moCompProfile_c"), rec(100, "moCompFace_c"),
                    rec(130, "moFaceRef_c"), rec(200, "moProfileFeature_c")];
        assert_eq!(face_profiles(&recs, 0, 400), vec![(100, 200)]);
    }

    #[test]
    fn a_boundary_feature_names_its_profiles_after_a_contact_record() {
        let mut b = vec![0u8; 300];
        for (at, sketch) in [(100, 9u32), (160, 7)] {
            b[at..at + 4].copy_from_slice(&[0xFF; 4]);
            b[at + 12..at + 16].copy_from_slice(&sketch.to_le_bytes());
        }
        let recs = [rec(40, "moWireContact_c"), rec(100, "moCompProfile_c"), rec(160, "moCompProfile_c")];
        assert_eq!(read_loft(&b, &recs, 0, 300, &[7, 9], true), (vec![9, 7], vec![]));
    }
}
