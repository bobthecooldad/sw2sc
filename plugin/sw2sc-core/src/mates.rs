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
use std::collections::{HashMap, HashSet};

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

/// A side whose saved face and component are explicit but whose geometric descriptor was not
/// decoded. Keep these separate from `Entity`: they do not supply a point, direction, or radius.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SideRef {
    pub face: String,
    pub component: String,
    pub face_offset: usize,
    pub component_offset: usize,
}

/// One mate.
#[derive(Clone, Debug, PartialEq)]
pub struct Mate {
    /// The kind, from the class: `Coincident`, `Concentric`, `Parallel`, `Distance` …
    pub kind: String,
    pub name: String,
    pub entities: Vec<Entity>,
    /// Explicit ordered face/component side pairs when fewer than two geometric entities decode.
    pub side_refs: Vec<SideRef>,
    /// The classes of the records it holds, in order (for reading what isn't read yet).
    pub classes: Vec<String>,
    /// Every instance it names (`part-1@assembly`), in order, each once.
    pub instances: Vec<String>,
    /// Its dimension's value (a distance in mm, an angle in degrees), where it has one: the
    /// number 30 bytes past the dimension's name (`D1`).
    pub value: Option<f64>,
    /// Face identities saved by older plane references, in side order. These need the
    /// corresponding part's topology to recover geometry.
    pub legacy_planes: Vec<FaceKey>,
    /// A full circular edge (its two bordering faces) and a cylindrical face.
    pub legacy_circle_cylinder: Option<([FaceKey; 2], FaceKey)>,
    /// Full saved part paths proven by the external-object records for each face key.
    pub legacy_owners: HashMap<FaceKey, String>,
    pub legacy_owner_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FaceKey {
    pub feature: u32,
    pub stamp: u32,
    pub local: u32,
}

/// Read the identity of the selected face, before the optional neighboring-face records.
/// An embedded external object contains three strings and a fixed header. A previously
/// written external object is a two-byte archive reference.
fn legacy_face_at(s: &[u8], offset: usize, new_class: bool) -> Option<(FaceKey, usize, usize)> {
    let word = |i: usize| Some(u16::from_le_bytes(s.get(i..i + 2)?.try_into().ok()?));
    let after = |i: usize| -> Option<usize> {
        if word(i)? == 0xffff {
            let n = word(i + 4)? as usize;
            (n > 0 && n <= 64 && s.get(i + 6..i + 6 + n)?.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')).then_some(i + 6 + n)
        } else if word(i)? & 0x8000 != 0 {
            Some(i + 2)
        } else {
            None
        }
    };
    let start = if new_class { after(offset)? } else { offset + 2 };
    // The two extreme bounding-box values precede the selected surface object.
    let sentinel = 1e100f64.to_le_bytes().repeat(2);
    let at = s.get(start..(start + 64).min(s.len()))?.windows(16).position(|w| w == sentinel)? + start;
    if word(at + 16)? != 0 { return None; }
    let surface = after(at + 18)?;
    if word(surface)? != 0 { return None; }
    let external = after(surface + 2)?;
    let tag = word(external)?;
    let key_at = if tag < 0x8000 {
        if tag == 0 { return None; }
        external + 2
    } else {
        let mut i = after(external)?;
        // The external object begins with its base object and three UTF-16 strings.
        if word(i)? & 0x8000 == 0 { return None; }
        i += 2;
        let mut strings = 0;
        for _ in 0..8 {
            i += s.get(i..(i + 2048).min(s.len()))?.windows(3).position(|w| w == [0xff, 0xfe, 0xff])?;
            if s.get(i..i + 3)? != [0xff, 0xfe, 0xff] { return None; }
            let n = *s.get(i + 3)? as usize;
            if n == 255 { return None; }
            i = i.checked_add(4 + n * 2)?;
            if n != 0 { strings += 1; }
            if strings == 3 { break; }
        }
        if strings != 3 { return None; }
        i + 12
    };
    let u32_at = |i: usize| Some(u32::from_le_bytes(s.get(i..i + 4)?.try_into().ok()?));
    let key = FaceKey { feature: u32_at(key_at)?, stamp: u32_at(key_at + 4)?, local: u32_at(key_at + 8)? };
    (key.feature > 0 && key.feature < 0x7fff && key.stamp > 0 && key.local < 0x1000000).then_some((key, key_at + 12, external))
}

fn legacy_face(s: &[u8], offset: usize, new_class: bool) -> Option<FaceKey> {
    legacy_face_at(s, offset, new_class).map(|x| x.0)
}

/// Normalize the saved Windows path without resolving it on the current machine.
pub fn saved_path(path: &str) -> Option<String> {
    let p = path.replace('/', "\\").to_lowercase();
    let b = p.as_bytes();
    let (prefix, rest) = if b.len() >= 3 && b[0].is_ascii_alphabetic() && &b[1..3] == b":\\" {
        (&p[..3], &p[3..])
    } else if let Some(rest) = p.strip_prefix("\\\\") {
        ("\\\\", rest)
    } else { return None };
    let parts: Vec<_> = rest.split('\\').filter(|x| !x.is_empty()).collect();
    if parts.is_empty() || parts.iter().any(|x| *x == "." || *x == "..") { return None; }
    Some(format!("{prefix}{}", parts.join("\\")))
}

/// Read explicit external paths. A reference to the first instance of the class can be
/// resolved from the corroborated raw class tag. Later instances carry no object number
/// in their bodies and the general archive scanner's estimated numbers can drift.
fn legacy_external_objects(s: &[u8], recs: &[crate::archive::Record]) -> (HashMap<usize, String>, HashMap<u16, (usize, String)>) {
    let word = |i: usize| -> Option<u16> { Some(u16::from_le_bytes(s.get(i..i + 2)?.try_into().ok()?)) };
    let parse = |r: &crate::archive::Record| -> Option<String> {
        let tag = word(r.offset)?;
        let mut i = if r.new_class {
            let n = word(r.offset + 4)? as usize;
            if tag != 0xffff || s.get(r.offset + 6..r.offset + 6 + n)? != b"moExtObject_c" { return None; }
            r.offset + 6 + n
        } else {
            if tag < 0x8000 || tag == 0xffff { return None; }
            r.offset + 2
        };
        if word(i)? & 0x8000 == 0 { return None; }
        i += 2;
        let mut strings = Vec::new();
        for n in 0..3 {
            if n != 0 { i += s.get(i..(i + 256).min(s.len()))?.windows(3).position(|w| w == [0xff, 0xfe, 0xff])?; }
            if s.get(i..i + 3)? != [0xff, 0xfe, 0xff] { return None; }
            let len = *s.get(i + 3)? as usize;
            if len == 255 { return None; }
            let raw = s.get(i + 4..i + 4 + 2 * len)?;
            let units: Vec<_> = raw.chunks_exact(2).map(|x| u16::from_le_bytes([x[0], x[1]])).collect();
            strings.push(String::from_utf16(&units).ok()?);
            i += 4 + 2 * len;
        }
        let path = saved_path(&strings[0])?;
        path.ends_with(".sldprt").then_some(path)
    };
    let (mut direct, mut first, mut tags) = (HashMap::new(), Vec::new(), HashSet::new());
    for r in recs.iter().filter(|r| r.cls == "moExtObject_c") {
        let Some(path) = parse(r) else { continue };
        if r.new_class { first.push((r.offset, r.number - 1, path.clone())); }
        else if let Some(tag) = word(r.offset) { tags.insert(tag & 0x7fff); }
        direct.insert(r.offset, path);
    }
    let mut by_id = HashMap::new();
    if first.len() == 1 && tags.len() == 1 {
        let (offset, estimated_class, _path) = &first[0];
        let tag = *tags.iter().next().unwrap();
        if tag == 0 || tag >= 0x7fff || i64::from(tag) != *estimated_class { return (direct, by_id); }
        // Enumerate every raw class tag. A byte collision or an unparsed definition
        // invalidates the reused-object map.
        let raw_ext = (0x8000u16 | tag).to_le_bytes();
        let positions: HashSet<_> = s.windows(2).enumerate().filter_map(|(i, b)| (b == raw_ext).then_some(i)).collect();
        let mut definitions: Vec<_> = direct.keys().copied().collect();
        definitions.sort_unstable();
        let fr: Vec<_> = recs.iter().filter(|r| r.cls == "moFR_c" && r.new_class).collect();
        if fr.len() != 1 || definitions.first() != Some(offset)
            || positions != definitions.iter().skip(1).copied().collect()
            || fr[0].offset + 6 + "moFR_c".len() != *offset
            || s.get(fr[0].offset + 6..*offset) != Some(b"moFR_c")
            || !(0 < fr[0].number - 1 && fr[0].number - 1 < 0x7fff) { return (direct, by_id); }
        let fr_tag = (0x8000u16 | (fr[0].number - 1) as u16).to_le_bytes();
        let mut first_use = HashMap::new();
        for (at, _) in s.windows(2).enumerate().filter(|(_, b)| *b == fr_tag) {
            if at < fr[0].offset { return (direct, by_id); }
            let Some(ptr) = word(at + 2) else { return (direct, by_id) };
            if ptr == (0x8000 | tag) {
                if !direct.contains_key(&(at + 2)) { return (direct, by_id); }
            } else if ptr > 0 && ptr < 0x8000 {
                let Some(raw) = s.get(at + 4..at + 16) else { return (direct, by_id) };
                let vals: Vec<u32> = raw.chunks_exact(4).map(|x| u32::from_le_bytes(x.try_into().unwrap())).collect();
                if vals[0] == 0 || vals[0] >= 0x7fff || vals[1] == 0 || vals[2] >= 0x1000000 { return (direct, by_id); }
                first_use.entry(ptr).or_insert(at + 2);
            } else { return (direct, by_id); }
        }
        let mut ids: HashSet<_> = first_use.keys().copied().collect();
        ids.insert(tag + 1);
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_unstable();
        if ids.len() != definitions.len() || ids.first() != Some(&(tag + 1))
            || ids.iter().zip(&definitions).any(|(id, d)| first_use.get(id).is_some_and(|u| u <= d)) {
            return (direct, by_id);
        }
        for (id, d) in ids.into_iter().zip(definitions) {
            by_id.insert(id, (d, direct[&d].clone()));
        }
    }
    (direct, by_id)
}

fn legacy_owners(s: &[u8], recs: &[crate::archive::Record], start: usize, stop: usize,
                 keys: &HashSet<FaceKey>, circle: Option<([FaceKey; 2], FaceKey)>,
                 ext: &(HashMap<usize, String>, HashMap<u16, (usize, String)>)) -> HashMap<FaceKey, String> {
    let mut found: HashMap<FaceKey, Option<String>> = HashMap::new();
    let mut add = |key, path: Option<String>| {
        found.entry(key).and_modify(|prev| { if *prev != path { *prev = None; } }).or_insert(path);
    };
    for r in recs.iter().filter(|r| start <= r.offset && r.offset < stop && matches!(r.cls.as_str(), "moFaceRef_c" | "moEdgeRef_c")) {
        let Some((key, _, at)) = legacy_face_at(s, r.offset, r.new_class) else { continue };
        if !keys.contains(&key) { continue; }
        let path = ext.0.get(&at).cloned().or_else(|| {
            let tag = u16::from_le_bytes(s.get(at..at + 2)?.try_into().ok()?);
            ext.1.get(&tag).filter(|(offset, _)| *offset < at).map(|(_, path)| path.clone())
        });
        add(key, path.clone());
        if r.cls == "moEdgeRef_c" {
            if let Some((pair, _)) = circle {
                if key == pair[0] { add(pair[1], path); }
            }
        }
    }
    found.into_iter().filter_map(|(key, path)| Some((key, path?))).collect()
}

/// An edge reference carries the faces on either side. Require the second reference to
/// have the same external-object number as the first and the same nested record layout.
fn legacy_circle_cylinder(s: &[u8], recs: &[crate::archive::Record], start: usize, stop: usize) -> Option<([FaceKey; 2], FaceKey)> {
    let wrappers: Vec<_> = recs.iter().enumerate().filter(|(_, r)| r.offset >= start && r.offset < stop
        && matches!(r.cls.as_str(), "moPlaneRef_w" | "moCircleRef_w" | "moCylinderRef_w")).collect();
    if wrappers.len() != 2 { return None; }
    let (circle, cylinder) = (wrappers.iter().find(|(_, r)| r.cls == "moCircleRef_w")?.0,
                              wrappers.iter().find(|(_, r)| r.cls == "moCylinderRef_w")?.0);
    let face_in = |i: usize, cls: &str| -> Option<&crate::archive::Record> {
        recs.get(i + 1..)?.iter().take_while(|r| r.offset < stop && !matches!(r.cls.as_str(), "moPlaneRef_w" | "moCircleRef_w" | "moCylinderRef_w"))
            .find(|r| r.cls == cls)
    };
    let edge = face_in(circle, "moEdgeRef_c")?;
    let (a, end, _) = legacy_face_at(s, edge.offset, edge.new_class)?;
    let w = |i| Some(u16::from_le_bytes(s.get(i..i + 2)?.try_into().ok()?));
    if w(end)? & 0x8000 == 0 || w(end + 2)? != 0 || w(end + 4)? & 0x8000 == 0
        || w(end + 6)? == 0 || w(end + 6)? >= 0x8000 || w(end)? != w(end - 20)?
        || w(end + 4)? != w(end - 16)? || w(end + 6)? != w(end - 14)? { return None; }
    let u = |i| Some(u32::from_le_bytes(s.get(i..i + 4)?.try_into().ok()?));
    let b = FaceKey { feature: u(end + 8)?, stamp: u(end + 12)?, local: u(end + 16)? };
    if b.feature == 0 || b.feature >= 0x7fff || b.stamp == 0 || b.local >= 0x1000000 || a == b { return None; }
    let face = face_in(cylinder, "moFaceRef_c")?;
    Some(([a, b], legacy_face(s, face.offset, face.new_class)?))
}

fn legacy_planes(s: &[u8], recs: &[crate::archive::Record], start: usize, stop: usize) -> Vec<FaceKey> {
    let mut out = Vec::new();
    for (i, _) in recs.iter().enumerate().filter(|(_, r)| r.offset >= start && r.offset < stop && r.cls == "moPlaneRef_w") {
        for f in recs[i + 1..].iter().take_while(|f| f.offset < stop && !matches!(f.cls.as_str(), "moPlaneRef_w" | "moCircleRef_w" | "moCylinderRef_w")) {
            if f.cls == "moFaceRef_c" {
                if let Some(key) = legacy_face(s, f.offset, f.new_class) { out.push(key); }
                break;
            }
        }
    }
    out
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

/// Recover two ordered side references when each saved surface key is immediately followed by
/// its component occurrence. Reject missing, extra, or interleaved candidates instead of pairing
/// by proximity across an ambiguous mate record.
fn side_refs(ts: &[(usize, String)]) -> Vec<SideRef> {
    let faces: Vec<_> = ts.iter().filter(|(_, t)| {
        let t = t.trim().trim_end_matches(',').trim();
        t.split_once(',').is_some_and(|(class, rest)| class.starts_with("mo") && class.contains("SurfIdRep") && !rest.trim().is_empty())
    }).collect();
    let components: Vec<_> = ts.iter().filter(|(_, t)| t.contains('@') && !t.contains('\\')).collect();
    if faces.len() != 2 || components.len() != 2
        || faces[0].0 >= components[0].0
        || components[0].0 >= faces[1].0
        || faces[1].0 >= components[1].0
    {
        return Vec::new();
    }
    faces.into_iter().zip(components).map(|((face_offset, face), (component_offset, component))| SideRef {
        face: face.trim().trim_end_matches(',').trim().to_string(),
        component: component.trim().to_string(),
        face_offset: *face_offset,
        component_offset: *component_offset,
    }).collect()
}

/// Accept a saved old path only when both headers and the biography corroborate it.
pub fn provenance_alias(sw: &SwFile, current: &str) -> Option<String> {
    let current = saved_path(current)?;
    let a = sw.streams.get("Contents/Config-0-ModelHeader")?;
    let b = sw.streams.get("Header2")?;
    let bio = sw.streams.get("_MO_VERSION_11000/Biography")?;
    if a.is_empty() || a != b { return None; }
    let header = texts(a);
    let paths: Vec<_> = header.iter().enumerate().filter_map(|(i, (_, t))| {
        saved_path(t).filter(|p| p.ends_with(".sldprt")).map(|p| (i, p))
    }).collect();
    if paths.len() != 1 { return None; }
    let (i, old) = &paths[0];
    let stem = old.rsplit('\\').next()?.strip_suffix(".sldprt")?;
    if old == &current || header.get(i + 1)?.1.to_lowercase() != stem { return None; }
    let history: Vec<_> = texts(bio).into_iter().filter_map(|(_, t)| {
        saved_path(&t).filter(|p| p.ends_with(".sldprt"))
    }).collect();
    if history.len() < 3 || history[history.len()-3..] != [old.clone(), old.clone(), current] { return None; }
    Some(old.clone())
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
    // (the table below grows as their product: a damaged list must not fill memory)
    if nt.saturating_mul(nc) > 4_000_000 {
        return Vec::new();
    }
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
    let external = legacy_external_objects(s, &recs);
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
        let legacy_planes = if entities.is_empty() && kind == "Coincident" { legacy_planes(s, &recs, *start, span_end) } else { Vec::new() };
        let legacy_circle_cylinder = if entities.is_empty() && kind == "Coincident" { legacy_circle_cylinder(s, &recs, *start, span_end) } else { None };
        let side_refs = if entities.len() < 2 { side_refs(&ts) } else { Vec::new() };
        let mut keys: HashSet<_> = legacy_planes.iter().copied().collect();
        if let Some((pair, cylinder)) = legacy_circle_cylinder { keys.extend([pair[0], pair[1], cylinder]); }
        let legacy_owners = if keys.is_empty() { HashMap::new() } else { legacy_owners(s, &recs, *start, span_end, &keys, legacy_circle_cylinder, &external) };
        out.push(Mate { kind, name, entities, side_refs, classes, instances, value, legacy_planes, legacy_circle_cylinder,
            legacy_owners, legacy_owner_error: None });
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
    use super::{aligned, kind_by_name, legacy_circle_cylinder, legacy_face, offset, side_refs, tag_classes, texts, Entity, FaceKey};

    #[test]
    fn external_objects_use_only_proven_archive_ids() {
        use crate::archive::Record;
        fn txt(s: &str) -> Vec<u8> {
            let mut b = vec![0xff, 0xfe, 0xff, s.len() as u8];
            b.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
            b
        }
        fn class(s: &str) -> Vec<u8> {
            let mut b = vec![0xff, 0xff, 1, 0, s.len() as u8, 0];
            b.extend(s.as_bytes()); b
        }
        fn reference(id: u16) -> Vec<u8> {
            let mut b = Vec::new();
            for x in [0x8005u16, id] { b.extend(x.to_le_bytes()); }
            for x in [1u32, 10, 0, 0] { b.extend(x.to_le_bytes()); }
            b
        }
        let mut b = class("moFR_c");
        let first = b.len();
        b.extend(class("moExtObject_c"));
        b.extend(0x800eu16.to_le_bytes());
        for s in [r"C:\source.sldprt", "source", "Default"] { b.extend(txt(s)); }
        b.extend(reference(8));
        let second = b.len();
        b.extend(0x8007u16.to_le_bytes()); b.extend(0x800eu16.to_le_bytes());
        for s in [r"C:\copy.sldprt", "copy", "Default"] { b.extend(txt(s)); }
        b.extend(reference(9));
        let recs = vec![Record { offset: 0, number: 6, cls: "moFR_c".into(), new_class: true },
                        Record { offset: first, number: 8, cls: "moExtObject_c".into(), new_class: true },
                        Record { offset: second, number: 999, cls: "moExtObject_c".into(), new_class: false }];
        let (direct, reused) = super::legacy_external_objects(&b, &recs);
        assert_eq!(direct.get(&first).map(String::as_str), Some(r"c:\source.sldprt"));
        assert_eq!(direct.get(&second).map(String::as_str), Some(r"c:\copy.sldprt"));
        assert_eq!(reused.get(&8).map(|(_, p)| p.as_str()), Some(r"c:\source.sldprt"));
        assert_eq!(reused.get(&9).map(|(_, p)| p.as_str()), Some(r"c:\copy.sldprt"));
        assert!(!reused.contains_key(&999));
        assert!(super::legacy_external_objects(&b, &recs[..2]).1.is_empty());
        let mut extra_tag = b.clone(); extra_tag.extend(0x8007u16.to_le_bytes());
        assert!(super::legacy_external_objects(&extra_tag, &recs).1.is_empty());
        let mut extra_id = b.clone(); extra_id.extend(reference(10));
        assert!(super::legacy_external_objects(&extra_id, &recs).1.is_empty());
        let mut early = b.clone();
        early[second - 18..second - 16].copy_from_slice(&9u16.to_le_bytes());
        assert!(super::legacy_external_objects(&early, &recs).1.is_empty());
    }

    #[test]
    fn provenance_requires_both_headers_and_exact_biography() {
        use crate::swfile::SwFile;
        use std::collections::BTreeMap;
        fn txt(s: &str) -> Vec<u8> {
            let mut b = vec![0xff, 0xfe, 0xff, s.len() as u8];
            b.extend(s.encode_utf16().flat_map(u16::to_le_bytes)); b
        }
        let old = r"C:\old.sldprt";
        let current = r"C:\new.sldprt";
        let header = [txt(old), txt("old")].concat();
        let bio = [txt(old), txt(old), txt(current)].concat();
        let mut sw = SwFile { name: String::new(), container: "test", warnings: Vec::new(), streams: BTreeMap::from([
            ("Contents/Config-0-ModelHeader".into(), header.clone()),
            ("Header2".into(), header),
            ("_MO_VERSION_11000/Biography".into(), bio),
        ]) };
        assert_eq!(super::provenance_alias(&sw, current).as_deref(), Some(r"c:\old.sldprt"));
        assert!(super::provenance_alias(&sw, r"C:\other.sldprt").is_none());
        sw.streams.insert("_MO_VERSION_11000/Biography".into(), [txt(old), txt(r"C:\other.sldprt"), txt(current)].concat());
        assert!(super::provenance_alias(&sw, current).is_none());
        sw.streams.insert("_MO_VERSION_11000/Biography".into(), [txt(old), txt(old), txt(current)].concat());
        sw.streams.insert("Header2".into(), txt(old));
        assert!(super::provenance_alias(&sw, current).is_none());
    }

    #[test]
    fn circular_edge_requires_two_faces_from_the_same_external_object() {
        use crate::archive::Record;
        fn reference(key: [u32; 3]) -> Vec<u8> {
            let mut b = Vec::new();
            b.extend(0x8001u16.to_le_bytes());
            b.extend(1e100f64.to_le_bytes().repeat(2));
            for w in [0u16, 0x8002, 0, 0x8003, 42] { b.extend(w.to_le_bytes()); }
            for v in key { b.extend(v.to_le_bytes()); }
            b
        }
        let mut b = vec![0, 0];
        let edge = b.len(); b.extend(reference([17, 12345, 6]));
        let second = b.len();
        for w in [0x8002u16, 0, 0x8003, 42] { b.extend(w.to_le_bytes()); }
        for v in [17u32, 12345, 7] { b.extend(v.to_le_bytes()); }
        let cyl = b.len(); b.extend([0, 0]);
        let face = b.len(); b.extend(reference([19, 12346, 1]));
        let rec = |offset, cls: &str| Record { offset, number: 0, cls: cls.into(), new_class: false };
        let recs = vec![rec(0, "moCircleRef_w"), rec(edge, "moEdgeRef_c"), rec(cyl, "moCylinderRef_w"), rec(face, "moFaceRef_c")];
        assert_eq!(legacy_circle_cylinder(&b, &recs, 0, b.len()), Some(([
            FaceKey { feature: 17, stamp: 12345, local: 6 }, FaceKey { feature: 17, stamp: 12345, local: 7 }],
            FaceKey { feature: 19, stamp: 12346, local: 1 })));
        b[second + 6] = 43;
        assert!(legacy_circle_cylinder(&b, &recs, 0, b.len()).is_none());
    }

    #[test]
    fn selected_face_precedes_neighbor_references() {
        let mut b = Vec::new();
        b.extend(0x8001u16.to_le_bytes());
        b.extend(1e100f64.to_le_bytes().repeat(2));
        b.extend(0u16.to_le_bytes());
        b.extend(0x8002u16.to_le_bytes());
        b.extend(0u16.to_le_bytes());
        b.extend(0x8003u16.to_le_bytes());
        b.extend(42u16.to_le_bytes());
        for n in [17u32, 12345, 6] { b.extend(n.to_le_bytes()); }
        b.extend([0x04, 0x80, 0, 0]);
        for n in [18u32, 12345, 7] { b.extend(n.to_le_bytes()); }
        assert_eq!(legacy_face(&b, 0, false), Some(FaceKey { feature: 17, stamp: 12345, local: 6 }));
        b[2] = 0;
        assert_eq!(legacy_face(&b, 0, false), None);
        assert_eq!(legacy_face(&b[..8], 0, false), None);
    }

    #[test]
    fn embedded_external_face_skips_empty_strings() {
        let mut b = Vec::new();
        b.extend(0x8001u16.to_le_bytes());
        b.extend(1e100f64.to_le_bytes().repeat(2));
        for w in [0u16, 0x8002, 0, 0x8003, 0xffff, 1, 4] { b.extend(w.to_le_bytes()); }
        b.extend(b"test");
        b.extend(0x8004u16.to_le_bytes());
        for text in ["part", "", "model", "config"] {
            b.extend([0xff, 0xfe, 0xff, text.len() as u8]);
            b.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            b.extend([0, 0]);
        }
        // The fixed fields follow the final string directly.
        b.truncate(b.len() - 2);
        b.extend([0u8; 12]);
        for n in [27u32, 9876, 2] { b.extend(n.to_le_bytes()); }
        assert_eq!(legacy_face(&b, 0, false), Some(FaceKey { feature: 27, stamp: 9876, local: 2 }));
    }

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

    #[test]
    fn two_explicit_side_references_require_ordered_unambiguous_pairs() {
        let ts = vec![
            (10, "moFromSktEntSurfIdRep_c,58,30,".to_string()),
            (70, "PartA-1@Assembly".to_string()),
            (120, "moSimpleSurfIdRep_c,17,36,".to_string()),
            (180, "SubAssembly-1@Assembly/PartB-2@SubAssembly".to_string()),
        ];
        let got = side_refs(&ts);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].face, "moFromSktEntSurfIdRep_c,58,30");
        assert_eq!(got[0].component, "PartA-1@Assembly");
        assert_eq!(got[1].face, "moSimpleSurfIdRep_c,17,36");
        assert_eq!(got[1].component, "SubAssembly-1@Assembly/PartB-2@SubAssembly");
        assert_eq!((got[0].face_offset, got[0].component_offset), (10, 70));

        let extra_component = [ts.clone(), vec![(210, "PartC-1@Assembly".to_string())]].concat();
        let missing_face = vec![ts[0].clone(), ts[1].clone(), ts[3].clone()];
        let interleaved = vec![
            (10, "moFromSktEntSurfIdRep_c,58,30,".to_string()),
            (50, "moSimpleSurfIdRep_c,17,36,".to_string()),
            (70, "PartA-1@Assembly".to_string()),
            (180, "SubAssembly-1@Assembly/PartB-2@SubAssembly".to_string()),
        ];
        assert!(side_refs(&extra_component).is_empty());
        assert!(side_refs(&missing_face).is_empty());
        assert!(side_refs(&interleaved).is_empty());
    }
}
