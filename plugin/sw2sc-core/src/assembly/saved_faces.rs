use super::*;

/// Flat faces identified by the same feature, save stamp and local index as a mate.
/// The tag is checked on the face itself, after the transmit stream has been parsed.
pub(super) fn saved_planes(sw: &SwFile, keys: &HashSet<crate::mates::FaceKey>, expired: &dyn Fn() -> bool) -> (HashMap<crate::mates::FaceKey, Vec<([f64; 3], [f64; 3])>>, HashSet<crate::mates::FaceKey>) {
    use crate::parasolid::F;
    let mut out: HashMap<_, Vec<_>> = HashMap::new();
    let (mut seen, mut ambiguous) = (HashSet::new(), HashSet::new());
    let prefixes: HashSet<[u8; 8]> = keys.iter().map(|k| {
        let mut b = [0; 8];
        b[..4].copy_from_slice(&k.feature.to_be_bytes());
        b[4..].copy_from_slice(&k.stamp.to_be_bytes());
        b
    }).collect();
    for (_, bytes) in crate::step::parasolid_sources(sw) {
        if expired() { return (HashMap::new(), HashSet::new()); }
        if !bytes.windows(8).any(|b| prefixes.contains(b)) { continue; }
        let Ok(part) = crate::parasolid::read(&bytes) else { continue };
        let mut names = HashMap::new();
        for face in part.of_type("FACE") {
            if expired() { return (HashMap::new(), HashSet::new()); }
            let mut face_keys = HashSet::new();
            let surf = part.get(face.p("surface")).filter(|s| s.name == "PLANE");
            let (mut a, mut hops) = (face.p("attributes_groups"), 0);
            while hops < 64 {
                let Some(attr) = part.get(a).filter(|n| n.name == "ATTRIBUTE") else { break };
                hops += 1;
                let definition = attr.p("definition");
                let name = names.entry(definition).or_insert_with(|| {
                    let Some(id) = part.get(definition).and_then(|d| part.get(d.p("identifier"))) else { return String::new() };
                    match id.get("string") {
                        Some(F::List(v)) => v.iter().map(F::ch).collect(),
                        Some(F::Char(c)) => c.to_string(),
                        _ => String::new(),
                    }
                });
                if name == "FACE_ID_2001" {
                    let vals: Vec<i64> = attr.get("fields").map_or(&[][..], F::list).iter()
                        .filter_map(|p| part.get(p.ptr()).filter(|n| n.name == "INT_VALUES"))
                        .flat_map(|n| n.get("values").map_or(&[][..], F::list).iter().map(F::int)).collect();
                    if vals.len() >= 5 && (0..=u32::MAX as i64).contains(&vals[1]) && (0..=u32::MAX as i64).contains(&vals[2]) && (0..=u32::MAX as i64).contains(&vals[4]) {
                        let key = crate::mates::FaceKey { feature: vals[1] as u32, stamp: vals[2] as u32, local: vals[4] as u32 };
                        if keys.contains(&key) && face_keys.insert(key) {
                            if !seen.insert(key) { ambiguous.insert(key); }
                            let values = out.entry(key).or_default();
                            if let Some(surf) = surf {
                                let (p, n) = (surf.v("pvec").map(|v| v * 1000.0), surf.v("normal"));
                                if p.iter().chain(n.iter()).all(|v| v.is_finite()) && (dot(n, n) - 1.0).abs() < 1e-6 {
                                    let n = if face.c("sense") == '-' { n.map(|v| -v) } else { n };
                                    values.push((p, n));
                                }
                            }
                        }
                    }
                }
                a = attr.p("next");
            }
        }
    }
    (out, ambiguous)
}

pub(super) type Round = ([f64; 3], [f64; 3], f64);
pub(super) type FaceKey = crate::mates::FaceKey;

#[derive(Default)]
pub(super) struct SavedRounds {
    pub(super) cylinders: HashMap<FaceKey, Vec<Round>>,
    pub(super) circles: HashMap<[FaceKey; 2], Vec<Round>>,
}

pub(super) fn coaxial(a: Round, b: Round) -> bool {
    let (p, d, r) = a;
    let (q, e, s) = b;
    let w = [0, 1, 2].map(|i| q[i] - p[i]);
    let along = dot(w, d);
    dot(d, e).abs() > 1.0 - 1e-6 && (r - s).abs() < 1e-3
        && (dot(w, w) - along * along).max(0.0).sqrt() < 1e-3
}

/// Explicit coincident faces must already meet within kernel precision: a looser tolerance can
/// let SolidCraft solve an almost-coincident pair by moving a placed occurrence.
pub(super) fn explicit_coincident_holds(a: &Entity, b: &Entity, axis_on_plane: bool) -> bool {
    const DISTANCE_MM: f64 = 1e-9;
    const ANGLE_SIN: f64 = 1e-12;
    let parallel = dot(cross(a.dir, b.dir), cross(a.dir, b.dir)).sqrt() < ANGLE_SIN;
    let w = [0, 1, 2].map(|i| b.point[i] - a.point[i]);
    if axis_on_plane {
        dot(a.dir, b.dir).abs() < ANGLE_SIN && dot(w, a.dir).abs() < DISTANCE_MM
    } else if a.kind == "cylinder" && b.kind == "cylinder" {
        // SolidCraft 0.79 solved these as cylindrical joints; the explicit pairs below moved a
        // placed component even when either one was added alone. Leave this form out until the
        // solver can preserve its placement exactly.
        false
    } else {
        parallel && crate::mates::offset(a, b).abs() < DISTANCE_MM
    }
}

/// Read cylinders and full circular edges only where the saved face tags identify them.
/// A circular curve must bound a planar face and a coaxial cylinder of the same radius.
pub(super) fn saved_rounds(sw: &SwFile, keys: &HashSet<FaceKey>, circles: &HashSet<[FaceKey; 2]>, expired: &dyn Fn() -> bool) -> SavedRounds {
    use crate::parasolid::F;
    let mut out = SavedRounds::default();
    let prefixes: HashSet<[u8; 8]> = keys.iter().map(|k| {
        let mut b = [0; 8];
        b[..4].copy_from_slice(&k.feature.to_be_bytes());
        b[4..].copy_from_slice(&k.stamp.to_be_bytes());
        b
    }).collect();
    for (_, bytes) in crate::step::parasolid_sources(sw) {
        if expired() { return SavedRounds::default(); }
        if !bytes.windows(8).any(|b| prefixes.contains(b)) { continue; }
        let Ok(part) = crate::parasolid::read(&bytes) else { continue };
        let mut tagged: HashMap<i64, Vec<FaceKey>> = HashMap::new();
        let mut names = HashMap::new();
        for face in part.of_type("FACE") {
            if expired() { return SavedRounds::default(); }
            let mut a = face.p("attributes_groups");
            for _ in 0..64 {
                let Some(attr) = part.get(a).filter(|n| n.name == "ATTRIBUTE") else { break };
                let definition = attr.p("definition");
                let name = names.entry(definition).or_insert_with(|| {
                    let Some(id) = part.get(definition).and_then(|d| part.get(d.p("identifier"))) else { return String::new() };
                    match id.get("string") {
                        Some(F::List(v)) => v.iter().map(F::ch).collect(),
                        Some(F::Char(c)) => c.to_string(),
                        _ => String::new(),
                    }
                });
                if name == "FACE_ID_2001" {
                    let vals: Vec<i64> = attr.get("fields").map_or(&[][..], F::list).iter()
                        .filter_map(|p| part.get(p.ptr()).filter(|n| n.name == "INT_VALUES"))
                        .flat_map(|n| n.get("values").map_or(&[][..], F::list).iter().map(F::int)).collect();
                    if vals.len() >= 5 && [vals[1], vals[2], vals[4]].iter().all(|&v| (0..=u32::MAX as i64).contains(&v)) {
                        let key = FaceKey { feature: vals[1] as u32, stamp: vals[2] as u32, local: vals[4] as u32 };
                        if keys.contains(&key) {
                            tagged.entry(face.index).or_default().push(key);
                            if let Some(surf) = part.get(face.p("surface")).filter(|s| s.name == "CYLINDER") {
                                if let Some(round) = round_surface(surf.v("pvec"), surf.v("axis"), surf.r("radius")) {
                                    out.cylinders.entry(key).or_default().push(round);
                                }
                            }
                        }
                    }
                }
                a = attr.p("next");
            }
        }
        if circles.is_empty() { continue; }
        for edge in part.of_type("EDGE") {
            if expired() { return SavedRounds::default(); }
            let Some(curve) = part.get(edge.p("curve")).filter(|c| c.name == "CIRCLE") else { continue };
            let Some(fin) = part.get(edge.p("fin")) else { continue };
            let Some(other) = part.get(fin.p("other")) else { continue };
            // A single-edge loop establishes that the curve is a complete circle.
            if fin.p("forward") != fin.index || other.p("forward") != other.index { continue; }
            let (Some(l), Some(r)) = (part.get(fin.p("loop")), part.get(other.p("loop"))) else { continue };
            let (Some(left), Some(right)) = (tagged.get(&l.p("face")), tagged.get(&r.p("face"))) else { continue };
            let (Some(lf), Some(rf)) = (part.get(l.p("face")), part.get(r.p("face"))) else { continue };
            let (Some(ls), Some(rs)) = (part.get(lf.p("surface")), part.get(rf.p("surface"))) else { continue };
            let cy = if ls.name == "PLANE" && rs.name == "CYLINDER" { rs }
                else if rs.name == "PLANE" && ls.name == "CYLINDER" { ls } else { continue };
            let Some(circle) = round_surface(curve.v("centre"), curve.v("normal"), curve.r("radius")) else { continue };
            let Some(cylinder) = round_surface(cy.v("pvec"), cy.v("axis"), cy.r("radius")) else { continue };
            if !coaxial(circle, cylinder) { continue; }
            for &a in left { for &b in right {
                let pair = if a < b { [a, b] } else { [b, a] };
                if circles.contains(&pair) { out.circles.entry(pair).or_default().push(circle); }
            }}
        }
    }
    out
}

pub(super) fn round_surface(p: [f64; 3], d: [f64; 3], r: f64) -> Option<Round> {
    (p.iter().chain(d.iter()).all(|v| v.is_finite()) && (dot(d, d) - 1.0).abs() < 1e-6 && r.is_finite() && r > 1e-7)
        .then_some((p.map(|v| v * 1000.0), d, r * 1000.0))
}

pub(super) fn explicit_face_identity(face: &str) -> Option<(u32, u32)> {
    let mut fields = face.split(',');
    if !matches!(fields.next()?, "moFromSktEntSurfIdRep_c" | "moSimpleSurfIdRep_c") { return None; }
    let feature = fields.next()?.parse().ok()?;
    let local = fields.next()?.parse().ok()?;
    fields.next().is_none().then_some((feature, local))
}

pub(super) fn unique_saved_round(stamps: &HashSet<i64>, matches: usize, rounds: &[Round]) -> Option<Round> {
    (stamps.len() == 1 && matches == 1 && rounds.len() == 1).then(|| rounds[0])
}

pub(super) type SavedSurface = (&'static str, [f64; 3], [f64; 3], Option<f64>);

pub(super) fn unique_saved_surface(stamps: &HashSet<i64>, matches: usize, surfaces: &[SavedSurface]) -> Option<SavedSurface> {
    (stamps.len() == 1 && matches == 1 && surfaces.len() == 1).then(|| surfaces[0])
}

/// Resolve a direct saved face identity to one unique plane or cylinder in the part's
/// Parasolid records. Both reference forms omit the stamp, so it must be recovered uniquely.
pub(super) fn saved_explicit_surface(part: &SwFile, face: &str, expired: &dyn Fn() -> bool) -> Option<SavedSurface> {
    use crate::parasolid::F;
    let (feature, local) = explicit_face_identity(face)?;
    let (mut stamps, mut matches, mut surfaces) = (HashSet::new(), 0usize, Vec::new());
    for (_, bytes) in crate::step::parasolid_sources(part) {
        if expired() { return None; }
        let Ok(ps) = crate::parasolid::read(&bytes) else { continue };
        let mut names = HashMap::new();
        for f in ps.of_type("FACE") {
            if expired() { return None; }
            let (mut a, mut hops, mut face_stamps) = (f.p("attributes_groups"), 0, HashSet::new());
            while hops < 64 {
                let Some(attr) = ps.get(a).filter(|n| n.name == "ATTRIBUTE") else { break };
                hops += 1;
                let definition = attr.p("definition");
                let name = names.entry(definition).or_insert_with(|| {
                    let Some(id) = ps.get(definition).and_then(|d| ps.get(d.p("identifier"))) else { return String::new() };
                    match id.get("string") { Some(F::List(v)) => v.iter().map(F::ch).collect(), Some(F::Char(c)) => c.to_string(), _ => String::new() }
                });
                if name == "FACE_ID_2001" {
                    let vals: Vec<i64> = attr.get("fields").map_or(&[][..], F::list).iter()
                        .filter_map(|p| ps.get(p.ptr()).filter(|n| n.name == "INT_VALUES"))
                        .flat_map(|n| n.get("values").map_or(&[][..], F::list).iter().map(F::int)).collect();
                    if vals.len() >= 5 && vals[1] == feature as i64 && vals[4] == local as i64
                        && (0..=u32::MAX as i64).contains(&vals[2]) {
                        face_stamps.insert(vals[2]);
                    }
                }
                a = attr.p("next");
            }
            if face_stamps.is_empty() { continue; }
            matches += 1;
            stamps.extend(face_stamps);
            let Some(surface) = ps.get(f.p("surface")) else { continue };
            match surface.name.as_str() {
                "PLANE" => {
                    let p = surface.v("pvec");
                    let n = surface.v("normal");
                    let length = dot(n, n).sqrt();
                    if length.is_finite() && length > 1e-12 {
                        surfaces.push(("plane", p.map(|v| v * 1000.0), n.map(|v| v / length), None));
                    }
                }
                "CYLINDER" => {
                    if let Some((p, d, r)) = round_surface(surface.v("pvec"), surface.v("axis"), surface.r("radius")) {
                        surfaces.push(("cylinder", p, d, Some(r)));
                    }
                }
                _ => {}
            }
        }
    }
    unique_saved_surface(&stamps, matches, &surfaces)
}

pub(super) type ExplicitPlane = ([f64; 3], [f64; 3]);

pub(super) fn explicit_parallel_pair_holds(a: &Entity, b: &Entity) -> bool {
    a.kind == "plane" && b.kind == "plane" && dot(a.dir, b.dir).abs() > 1.0 - 1e-6
}

/// A saved component segment must name the current definition exactly. Require the exact
/// instance and one matching design occurrence at each level so nested sides cannot bind by name.
pub(super) fn strict_occurrence_chain<'a>(tree: &'a Tree, occs: &[Value], component: &str) -> Option<(Vec<Value>, &'a Model)> {
    let mut model = tree.models.get(&tree.root)?;
    let mut parent = json!(0);
    let mut path = Vec::new();
    for seg in component.split('/') {
        let (inst_name, owner) = seg.rsplit_once('@')?;
        if owner != model.name { return None; }
        let (base, number) = inst_name.rsplit_once('-')?;
        let number: i64 = number.parse().ok()?;
        let insts: Vec<_> = model.instances.iter().filter(|i| i.number == number && i.name == base).collect();
        if insts.len() != 1 { return None; }
        let occurrence_name = format!("{}:{}", insts[0].name, insts[0].number);
        let found: Vec<_> = occs.iter().filter(|o| o["parent"] == parent && o["name"].as_str() == Some(occurrence_name.as_str())).collect();
        if found.len() != 1 { return None; }
        path.push(found[0].clone());
        parent = found[0]["component"].clone();
        model = tree.models.get(&insts[0].model)?;
    }
    Some((path, model))
}

pub(super) fn placed_explicit_plane(plane: ExplicitPlane, chain: &[Value]) -> Option<ExplicitPlane> {
    let mut it = chain.iter();
    let mut transform = it.next()?.get("transform")?.clone();
    for occurrence in it { transform = compose(&transform, occurrence.get("transform")?); }
    let point = to_world(&transform, plane.0, true);
    let normal = to_world(&transform, plane.1, false);
    (point.iter().chain(normal.iter()).all(|v| v.is_finite())).then_some((point, normal))
}
