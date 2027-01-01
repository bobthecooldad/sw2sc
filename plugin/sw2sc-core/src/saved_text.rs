//! Promote a text-only sketch only when its stored outline has one placement on the saved solid.
//! The ordinary rebuild and shape checks still decide whether the feature tree can be delivered.

use std::collections::HashSet;

use crate::design::unique_saved_text_plane;
use crate::features::{Feature, V3};
use crate::swfile::SwFile;

pub(super) fn prepare(sw: &SwFile, feats: &mut [Feature]) {
    if !feats.iter().any(|f| f.sketch.as_ref().is_some_and(|s| !s.texts.is_empty())) {
        return;
    }
    let mut vertices = Vec::new();
    for (_, data) in crate::step::parasolid_sources(sw) {
        // Every vertex read is an exact point of the saved solid, so a source or face the reader
        // can't follow only leaves fewer to match.
        let Ok(part) = crate::parasolid::read(&data) else { continue };
        let mut conv = crate::xtgeom::Converter::new(&part);
        for body in conv.bodies() {
            for shell in body.outer.iter().chain(&body.voids) {
                for face in &shell.faces {
                    for lp in &face.loops {
                        if let Some(v) = &lp.vertex { vertices.push(v.point); }
                        for (edge, _) in &lp.edges {
                            if let Some(v) = &edge.start { vertices.push(v.point); }
                            if let Some(v) = &edge.end { vertices.push(v.point); }
                        }
                    }
                }
            }
        }
    }
    promote(feats, &vertices);
}

fn promote(feats: &mut [Feature], vertices: &[V3]) {
    let mut placed = HashSet::new();
    // Lettering that no solid feature takes, or that only a wrap takes (onto a face its outlines
    // can't lie on), is where its record puts it: nothing on the saved solid can say more.
    let taken: HashSet<String> = feats.iter().filter(|f| f.cls != "moEmboss_c")
        .flat_map(|f| f.profile.iter().chain(&f.path).chain(&f.sections).chain(&f.guides).cloned()).collect();
    for f in feats.iter_mut() {
        if f.cls != crate::features::SKETCH || !matches!(f.kind.as_str(), "sketch" | "tbd")
            || !(f.reason.is_empty() || f.reason == "sketch curves not read") { continue; }
        let Some(sk) = f.sketch.as_mut() else { continue };
        // Other unread entities remain blockers even when the text itself is placed.
        if sk.problems.len() != 1 || !sk.problems[0].starts_with("sketch text: ") { continue; }
        let free = !taken.contains(&f.name) && !sk.texts.is_empty() && !sk.planes.is_empty();
        let Some(plane) = unique_saved_text_plane(sk, vertices).or_else(|| free.then_some(sk.choice)) else { continue };
        sk.choice = plane;
        sk.saved_text_plane = sk.plane();
        sk.problems.clear();
        f.kind = "sketch".into();
        f.reason.clear();
        placed.insert(f.name.clone());
    }
    // The reader may have inferred a face profile, or marked a first extrusion unread, solely
    // because the text outline was not yet written as curves.
    for f in feats {
        if !f.profile.as_ref().is_some_and(|p| placed.contains(p)) { continue; }
        if matches!(f.kind.as_str(), "boss" | "cut") { f.from_face = false; }
        if f.kind == "tbd" && f.reason == "its sketch's curves weren't read" {
            let kind = match f.cls.as_str() {
                crate::features::BOSS => "boss", crate::features::CUT => "cut", _ => continue,
            };
            f.kind = kind.into();
            f.reason.clear();
            f.from_face = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{sketch_text::{Segment, Text}, Sketch, FRONT};

    fn source() -> Vec<Feature> {
        let mut sk = Sketch::new("Sketch", 0);
        sk.add_plane(&(FRONT, [0.0; 3]), "first", false);
        let p = [[0.0, 0.0, 0.0], [0.002, 0.0, 0.0], [0.0, 0.001, 0.0]];
        sk.texts.push(Text { words: "A".into(), display_position: [0.0; 3], mode: 1,
            font: Some("Example".into()), height: Some(0.001), size_hint: Some(0),
            contours: vec![vec![Segment { kind: 1, points: vec![p[0], p[1]] },
                Segment { kind: 1, points: vec![p[1], p[2]] },
                Segment { kind: 1, points: vec![p[2], p[0]] }]] });
        sk.problems.push("sketch text: placement unverified".into());
        let mut f = Feature::new("tbd", "Sketch", 0, crate::features::SKETCH);
        f.reason = "sketch curves not read".into();
        f.sketch = Some(sk);
        let mut boss = Feature::new("boss", "Boss", 1, crate::features::BOSS);
        boss.profile = Some("Sketch".into());
        boss.from_face = true;
        vec![f, boss]
    }

    #[test]
    fn promotes_only_unique_placed_text_and_writes_link() {
        let mut fs = source();
        let vertices = [[0.0, 0.0, 0.0], [0.002, 0.0, 0.0], [0.0, 0.001, 0.0]];
        promote(&mut fs, &vertices);
        assert_eq!(fs[0].kind, "sketch");
        assert!(!fs[1].from_face);
        let sk = fs[0].sketch.as_mut().unwrap();
        assert!(sk.problems.is_empty());
        sk.add_plane(&(FRONT, [0.0, 0.0, 0.01]), "search alternative", false);
        sk.choice = 1;
        let doc = crate::design::sketch_feature(sk, 1, false);
        assert_eq!(sk.choice, 0);
        assert_eq!(doc["sketch"]["links"][0]["kind"], "text");
        assert_eq!(doc["sketch"]["curves"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn places_lettering_no_feature_takes_from_its_record() {
        let mut fs = source();
        fs.truncate(1);
        promote(&mut fs, &[]);
        assert_eq!(fs[0].kind, "sketch");
        assert!(fs[0].sketch.as_ref().unwrap().problems.is_empty());
    }

    #[test]
    fn leaves_unmatched_ambiguous_and_other_unread_entities_blocked() {
        let vertices = [[0.0, 0.0, 0.0], [0.002, 0.0, 0.0], [0.0, 0.001, 0.0]];
        let mut fs = source();
        promote(&mut fs, &[[9.0; 3]]);
        assert_eq!(fs[0].kind, "tbd");
        fs[0].sketch.as_mut().unwrap().problems.push("line not read".into());
        promote(&mut fs, &vertices);
        assert_eq!(fs[0].kind, "tbd");
        let mut fs = source();
        let sk = fs[0].sketch.as_mut().unwrap();
        sk.add_plane(&(FRONT, [0.0, 0.0, 0.01]), "second", false);
        let mut both = vertices.to_vec();
        both.extend(vertices.map(|mut p| { p[2] += 0.01; p }));
        promote(&mut fs, &both);
        assert_eq!(fs[0].kind, "tbd");
    }
}
