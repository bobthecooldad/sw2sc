//! An assembly's mates (`Contents/Config-<n>-MatesList`): each mate's kind and name, the
//! components it joins and the geometry of what it names on them, as SolidWorks saved them.
//!
//! The stream is an MFC archive like the feature stream (see `archive`): a mate is an object of a
//! class named after its kind (`moMateCoincident`, `moMateConcentric`, `moMateParallel`,
//! `moMateDistanceDim_c` …), its name the first text after it. What it names on each component
//! follows as a face description (`moFacetedData_c`: the face's id, such as
//! `moFromSktEntSurfIdRep_c,50,3`, and the instance, `name-1@assembly`) and its geometry: a plane
//! (`moAbsoluteRefPlnData_c`: a point and the normal, in metres, in the assembly's frame) or a
//! cylinder (`moRefCylinder_c`: a point on the axis, the axis and the radius). The mate's value
//! (a distance or an angle) and which way the faces look follow from that geometry.

use crate::archive::records;
use crate::swfile::SwFile;

/// What a mate names on one component.
#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    /// `plane` or `cylinder`.
    pub kind: &'static str,
    /// The component instance as SolidWorks names it (`part-1@assembly`), when the mate says.
    pub component: Option<String>,
    /// The face's id in the component's own history (`moFromSktEntSurfIdRep_c,50,3`).
    pub face: Option<String>,
    /// A point on the plane, or on the cylinder's axis (mm, the assembly's frame).
    pub point: [f64; 3],
    /// The plane's normal, or the cylinder's axis.
    pub dir: [f64; 3],
    /// The cylinder's radius (mm).
    pub radius: Option<f64>,
}

/// One mate.
#[derive(Clone, Debug, PartialEq)]
pub struct Mate {
    /// The kind, from the class: `Coincident`, `Concentric`, `Parallel`, `Distance` …
    pub kind: String,
    pub name: String,
    pub entities: Vec<Entity>,
    /// The classes of the records it holds, in order (for reading what isn't read yet).
    pub classes: Vec<String>,
    /// Every instance it names (`part-1@assembly`), in order, each once.
    pub instances: Vec<String>,
    /// Its dimension's value (a distance in mm, an angle in degrees), where it has one: the
    /// number 30 bytes past the dimension's name (`D1`).
    pub value: Option<f64>,
}

/// The texts (`FF FE FF` + length + UTF-16) in `b`, with where each starts.
fn texts(b: &[u8]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= b.len() {
        if b[i] == 0xFF && b[i + 1] == 0xFE && b[i + 2] == 0xFF {
            let (n, at) = if b[i + 3] == 0xFF && i + 6 <= b.len() { (u16::from_le_bytes([b[i + 4], b[i + 5]]) as usize, i + 6) } else { (b[i + 3] as usize, i + 4) };
            if n > 0 && at + 2 * n <= b.len() {
                let u: Vec<u16> = b[at..at + 2 * n].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                out.push((i, String::from_utf16_lossy(&u)));
                i = at + 2 * n;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn f64_at(b: &[u8], i: usize) -> Option<f64> {
    let v = f64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?);
    v.is_finite().then_some(v)
}

fn vec_at(b: &[u8], i: usize) -> Option<[f64; 3]> {
    Some([f64_at(b, i)?, f64_at(b, i + 8)?, f64_at(b, i + 16)?])
}

fn unit(v: [f64; 3]) -> bool {
    ((v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt() - 1.0).abs() < 1e-9
}

/// A point within reach of a machine (|x| < 100 m) and a unit vector after it, at `i`.
fn point_dir(b: &[u8], i: usize) -> Option<([f64; 3], [f64; 3])> {
    let (p, d) = (vec_at(b, i)?, vec_at(b, i + 24)?);
    (p.iter().all(|x| x.abs() < 100.0) && unit(d)).then_some((p, d))
}

const MM: f64 = 1000.0;

/// The mates of the assembly's first configuration, in the order SolidWorks keeps them.
pub fn read(sw: &SwFile) -> Vec<Mate> {
    let Some((_, stream)) = sw.streams.iter().find(|(k, _)| k.starts_with("Contents/Config-0") && k.ends_with("-MatesList")) else { return vec![] };
    read_stream(stream)
}

type Geo = (usize, &'static str, [f64; 3], [f64; 3], Option<f64>);

/// A cylinder's axis point, axis and radius at `i`.
fn cylinder_at(s: &[u8], i: usize) -> Option<([f64; 3], [f64; 3], f64)> {
    let (p, d) = point_dir(s, i)?;
    let r = f64_at(s, i + 48)?;
    (r > 1e-7 && r < 100.0).then_some((p, d, r))
}

/// Every plane (`moAbsoluteRefPlnData_c`) and cylinder (`moRefCylinder_c`) in the stream, by
/// where its record starts. The walk through the stream misses objects here, so the records
/// are found by their tag instead: the first one brings its class in (`FF FF` + name), and its
/// tag is then near the number the count gives the class: up to hundreds below it (the count
/// drifts here, mostly past the true number), a little above. Of the tags in that range, the one
/// the geometry follows most often is the class's: a plane's point and normal right after the
/// tag; a cylinder's as far past it as in the first record. (Further out, the bytes of doubles
/// such as -1.0, `F0 BF`, read as tags too.)
fn geometry(s: &[u8], recs: &[crate::archive::Record]) -> Vec<Geo> {
    let mut out: Vec<Geo> = Vec::new();
    let decl = |name: &str| recs.iter().find(|r| r.new_class && r.cls == name).map(|r| (r.offset, r.number - 1, r.offset + 6 + r.cls.len()));
    let tags_near = |off: usize, est: i64| -> Vec<usize> {
        (off + 1..s.len().saturating_sub(2))
            .filter(|&i| {
                let t = u16::from_le_bytes([s[i], s[i + 1]]);
                t & 0x8000 != 0 && t != 0xFFFF && (-1000..=150).contains(&((t & 0x7FFF) as i64 - est))
            })
            .collect()
    };
    let best = |hits: Vec<(u16, usize)>, ties: bool| -> Vec<usize> {
        let mut count: std::collections::HashMap<u16, usize> = std::collections::HashMap::new();
        hits.iter().for_each(|h| *count.entry(h.0).or_default() += 1);
        if std::env::var("SW2SC_TRACE_TAGS").is_ok() {
            let mut c: Vec<_> = count.iter().collect();
            c.sort_by_key(|x| std::cmp::Reverse(*x.1));
            eprintln!("geometry tags {:?}", c.iter().take(6).map(|(t, n)| (**t & 0x7FFF, **n)).collect::<Vec<_>>());
        }
        // (the geometry can come under two classes alike: where two tags tie, both; what reads as a
        // plane or cylinder by chance among them is told apart by what the mate says, see assembly)
        let most = count.values().copied().max().unwrap_or(0);
        let Some((&top, _)) = count.iter().filter(|c| *c.1 == most).min_by_key(|c| *c.0) else { return vec![] };
        hits.into_iter().filter(|h| if ties { count[&h.0] == most } else { h.0 == top }).map(|h| h.1).collect()
    };
    if let Some((off, est, at)) = decl("moAbsoluteRefPlnData_c") {
        if let Some((p, d)) = point_dir(s, at) {
            out.push((off, "plane", p, d, None));
        }
        let hits = tags_near(off, est).into_iter().filter(|&i| point_dir(s, i + 2).is_some()).map(|i| (u16::from_le_bytes([s[i], s[i + 1]]), i)).collect();
        for i in best(hits, true) {
            let (p, d) = point_dir(s, i + 2).unwrap();
            out.push((i, "plane", p, d, None));
        }
    }
    if let Some((off, est, at)) = decl("moRefCylinder_c") {
        if let Some(delta) = (0..1000).find(|&k| cylinder_at(s, at + k).is_some()) {
            let (p, d, r) = cylinder_at(s, at + delta).unwrap();
            out.push((off, "cylinder", p, d, Some(r)));
            let hits = tags_near(off, est).into_iter().filter(|&i| cylinder_at(s, i + 2 + delta).is_some()).map(|i| (u16::from_le_bytes([s[i], s[i + 1]]), i)).collect();
            for i in best(hits, true) {
                let (p, d, r) = cylinder_at(s, i + 2 + delta).unwrap();
                out.push((i, "cylinder", p, d, Some(r)));
            }
        }
    }
    out.sort_by_key(|g| g.0);
    out
}

/// The kind SolidWorks names a new mate of that kind after (`Konzentrisch3`, `Concentric3`), in
/// German or English: a renamed mate says nothing.
fn kind_by_name(name: &str) -> Option<&'static str> {
    let stem = name.trim().trim_end_matches(|c: char| c.is_ascii_digit()).trim().to_lowercase();
    Some(match stem.as_str() {
        "deckungsgleich" | "coincident" => "Coincident",
        "konzentrisch" | "concentric" => "Concentric",
        "abstand" | "distance" => "Distance",
        "parallel" => "Parallel",
        "senkrecht" | "perpendicular" => "Perpendicular",
        "winkel" | "angle" => "PlanarAngle",
        "langloch" | "slot" => "Slot",
        "symmetrisch" | "symmetric" => "Symmetric",
        "tangential" | "tangent" => "Tangent",
        "sperren" | "lock" => "Lock",
        "limitabstand" | "limitdistance" => "LimitDistance",
        "limitwinkel" | "limitangle" => "LimitPlanarAngle",
        "breite" | "width" => "Width",
        _ => return None,
    })
}

/// A mate class's kind (`moMateDistanceDim_c` → `Distance`).
fn kind_of(cls: &str) -> String {
    cls.trim_start_matches("moMate").trim_end_matches("_c").trim_end_matches("Dim").to_string()
}

/// Which class each tagged mate is. A tag is its class's index in the archive, and a class gets
/// its index where it is brought in, so the tags in order are the classes in the order they came
/// in, each tag one class, and a tag is used only after its class came in. The count of objects
/// drifts here (by hundreds, both ways), so a class's number as the count gives it only breaks
/// ties. Within that, the tags go to the classes their mates' default names say most often.
fn tag_classes(classes: &[(usize, i64, String)], tagged: &[(usize, i64, String)]) -> Vec<(usize, String)> {
    let mut tags: Vec<i64> = tagged.iter().map(|t| t.1).collect();
    tags.sort();
    tags.dedup();
    let mut cls: Vec<&(usize, i64, String)> = classes.iter().collect();
    cls.sort_by_key(|c| c.0);
    if std::env::var("SW2SC_TRACE_TAGS").is_ok() {
        for c in &cls {
            eprintln!("class {} at {} est {}", c.2, c.0, c.1);
        }
        for t in &tags {
            let mine: Vec<&(usize, i64, String)> = tagged.iter().filter(|m| m.1 == *t).collect();
            let mut names: Vec<String> = mine.iter().map(|m| kind_by_name(&m.2).unwrap_or("?").to_string()).collect();
            names.sort();
            names.dedup_by(|a, b| a == b);
            eprintln!("tag {t} first at {} n {} names {:?}", mine[0].0, mine.len(), names);
        }
    }
    let score = |t: i64, c: &(usize, i64, String)| -> Option<f64> {
        let mine: Vec<&(usize, i64, String)> = tagged.iter().filter(|m| m.1 == t).collect();
        if mine.iter().any(|m| m.0 < c.0) {
            return None;
        }
        let kind = kind_of(&c.2);
        let votes = mine.iter().filter(|m| kind_by_name(&m.2) == Some(kind.as_str())).count() as f64;
        Some(1.0 + votes - 1e-7 * (t - c.1).abs() as f64)
    };
    // best[j][k]: the most the first j tags score on the first k classes
    let (nt, nc) = (tags.len(), cls.len());
    let mut best = vec![vec![0.0f64; nc + 1]; nt + 1];
    let mut how = vec![vec![0u8; nc + 1]; nt + 1];
    for j in 1..=nt {
        for k in 1..=nc {
            let (mut b, mut h) = (best[j - 1][k], 1u8); // tag j-1 has no class
            if best[j][k - 1] > b {
                (b, h) = (best[j][k - 1], 2); // class k-1 has no tag
            }
            if let Some(sc) = score(tags[j - 1], cls[k - 1]) {
                if best[j - 1][k - 1] + sc > b {
                    (b, h) = (best[j - 1][k - 1] + sc, 3);
                }
            }
            best[j][k] = b;
            how[j][k] = h;
        }
    }
    let mut of = std::collections::HashMap::new();
    let (mut j, mut k) = (nt, nc);
    while j > 0 && k > 0 {
        match how[j][k] {
            1 => j -= 1,
            2 => k -= 1,
            _ => {
                of.insert(tags[j - 1], cls[k - 1].2.clone());
                j -= 1;
                k -= 1;
            }
        }
    }
    tagged.iter().filter_map(|m| of.get(&m.1).map(|c| (m.0, c.clone()))).collect()
}

/// The mates in a `MatesList` stream.
pub fn read_stream(s: &[u8]) -> Vec<Mate> {
    let recs = records(s, None, None, true);
    // A mate is its class's tag, then its feature part's tag and its name (`FF FE FF` …). The
    // count of objects can drift in this stream (see `archive`), so a mate's kind is not taken from
    // the count at its tag: the tags are matched to the classes brought in (`FF FF` + name) in
    // order, by the mates' default names where they still have them (`tag_classes`).
    let classes: Vec<(usize, i64, String)> = recs
        .iter()
        .filter(|r| r.new_class && r.cls.starts_with("moMate") && !r.cls.contains("Analysis"))
        .map(|r| (r.offset, r.number - 1, r.cls.clone()))
        .collect();
    // the feature part's tag, as the first mate shows it: a mate is a tag, this tag and a name
    let first = classes.iter().map(|c| c.0 + 6 + c.2.len()).find(|&i| s.get(i + 2..i + 5) == Some(&[0xFF, 0xFE, 0xFF][..]));
    let Some(part) = first.map(|i| [s[i], s[i + 1]]) else { return vec![] };
    let named_after = |i: usize| s.get(i..i + 5).is_some_and(|b| b[0..2] == part && b[2..5] == [0xFF, 0xFE, 0xFF]);
    let mut found: Vec<(usize, String)> = classes.iter().filter(|c| named_after(c.0 + 6 + c.2.len())).map(|c| (c.0, c.2.clone())).collect();
    let mut tagged: Vec<(usize, i64, String)> = Vec::new();
    for i in 0..s.len().saturating_sub(7) {
        if s[i + 1] & 0x80 == 0 || !named_after(i + 2) || classes.iter().any(|c| c.0 == i) {
            continue;
        }
        let tag = (u16::from_le_bytes([s[i], s[i + 1]]) & 0x7FFF) as i64;
        // a mate's dimension is named too (`D1`), under its own class
        let first = texts(&s[i + 4..(i + 400).min(s.len())]).into_iter().next();
        if first.as_ref().is_some_and(|t| t.0 == 0 && t.1.starts_with('D') && t.1[1..].chars().all(|c| c.is_ascii_digit())) {
            continue;
        }
        tagged.push((i, tag, first.map(|t| t.1).unwrap_or_default()));
    }
    for (i, cls) in tag_classes(&classes, &tagged) {
        found.push((i, cls));
    }
    found.sort();
    let geos = geometry(s, &recs);
    // each mate from its start to the next one's, the records it holds those starting in it
    let rec_at = |off: usize| recs.partition_point(|r| r.offset < off);
    let mut out = Vec::new();
    for (n, (start, cls)) in found.iter().enumerate() {
        let span_end = found.get(n + 1).map_or(s.len(), |f| f.0);
        let (k, end_rec) = (rec_at(*start), rec_at(span_end));
        let span = &s[*start..span_end];
        let kind = kind_of(cls);
        let ts = texts(span);
        let name = ts.first().map(|t| t.1.clone()).unwrap_or_default();
        let mut entities = Vec::new();
        for &(at, kind, p, d, r) in geos.iter().filter(|g| g.0 >= *start && g.0 < span_end) {
            // the face and the instance named last before it
            let before = at - start;
            let named = |want: fn(&str) -> bool| ts.iter().rev().find(|(i, t)| *i < before && want(t)).map(|(_, t)| t.trim().trim_end_matches(',').trim().to_string());
            let face = named(|t| t.starts_with("mo") && t.contains("SurfIdRep"));
            let component = named(|t| t.contains('@') && !t.contains('\\'));
            entities.push(Entity { kind, component, face, point: p.map(|x| x * MM), dir: d, radius: r.map(|x| x * MM) });
        }
        // One face read twice is other data read as geometry the second time: a face read both
        // as a plane and as a cylinder is the one the mate's kind takes (a cylinder for a
        // concentric mate, else a plane). (A face read twice alike can be two sides: the same
        // face of two placements of one part, where the instance isn't named again.)
        let mate_kind = kind_of(cls);
        let wants = if mate_kind == "Concentric" { "cylinder" } else { "plane" };
        let same = |a: &Entity, b: &Entity| a.face.is_some() && a.component.is_some() && a.face == b.face && a.component == b.component;
        let all = entities.clone();
        let mut entities: Vec<Entity> = Vec::new();
        for e in all.iter() {
            if all.iter().any(|o| same(o, e) && o.kind != e.kind && o.kind == wants) {
                continue;
            }
            entities.push(e.clone());
        }
        let classes = recs[k..end_rec].iter().map(|r| r.cls.clone()).collect();
        let mut instances: Vec<String> = Vec::new();
        for (_, t) in &ts {
            let t = t.trim().to_string();
            if t.contains('@') && !t.contains('\\') && !instances.contains(&t) {
                instances.push(t);
            }
        }
        let value = ts.iter().find(|(_, t)| t == "D1").and_then(|(i, _)| f64_at(span, i + 30)).filter(|v| v.abs() < 100.0).map(|v| if kind.contains("Angle") { v.to_degrees() } else { v * MM });
        out.push(Mate { kind, name, entities, classes, instances, value });
    }
    out
}

/// The signed distance of `b`'s plane from `a`'s, along `a`'s normal (mm).
pub fn offset(a: &Entity, b: &Entity) -> f64 {
    (0..3).map(|k| (b.point[k] - a.point[k]) * a.dir[k]).sum()
}

/// Whether two planes or axes look the same way (true) or opposite ways (false).
pub fn aligned(a: &Entity, b: &Entity) -> bool {
    (0..3).map(|k| a.dir[k] * b.dir[k]).sum::<f64>() > 0.0
}

#[cfg(test)]
mod tests {
    use super::{aligned, kind_by_name, offset, tag_classes, texts, Entity};

    fn plane(p: [f64; 3], d: [f64; 3]) -> Entity {
        Entity { kind: "plane", component: None, face: None, point: p, dir: d, radius: None }
    }

    #[test]
    fn offset_and_alignment_from_the_planes() {
        let (a, b) = (plane([24.722, -17.0, 1898.0], [1.0, 0.0, 0.0]), plane([27.722, -28.0, 1904.0], [1.0, 0.0, 0.0]));
        assert!((offset(&a, &b) - 3.0).abs() < 1e-9);
        assert!(aligned(&a, &b));
        assert!(!aligned(&a, &plane([0.0; 3], [-1.0, 0.0, 0.0])));
    }

    #[test]
    fn tags_go_to_the_classes_in_order() {
        // the count drifts past the tags; the class with no mates after it came in gets no tag
        let c = |at: usize, est: i64, n: &str| (at, est, n.to_string());
        let classes = vec![c(6, 1900, "moMateCoincident"), c(100, 2076, "moMateSlot"), c(200, 2248, "moMateDistanceDim_c"), c(5000, 9407, "moMatePlanarAngleDim_c")];
        let m = |at: usize, tag: i64, n: &str| (at, tag, n.to_string());
        let tagged = vec![m(50, 1900, "x"), m(300, 2128, "Abstand4"), m(400, 2020, "y"), m(500, 2128, "z")];
        let got = tag_classes(&classes, &tagged);
        assert_eq!(got, vec![(50, "moMateCoincident".into()), (300, "moMateDistanceDim_c".into()), (400, "moMateSlot".into()), (500, "moMateDistanceDim_c".into())]);
        assert_eq!(kind_by_name("Konzentrisch12"), Some("Concentric"));
        assert_eq!(kind_by_name("Bolzen links"), None);
    }

    #[test]
    fn texts_are_read_with_their_place() {
        let mut b = vec![0u8, 1, 0xFF, 0xFE, 0xFF, 2];
        b.extend("D1".encode_utf16().flat_map(|u| u.to_le_bytes()));
        assert_eq!(texts(&b), vec![(2, "D1".to_string())]);
    }
}
