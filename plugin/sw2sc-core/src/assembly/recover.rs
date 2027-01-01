use super::*;

/// Recover only two explicit saved planar sides. The shared saved-surface lookup enforces a
/// unique FACE_ID_2001 identity and supported surface; occurrence owners and placement are checked here.
pub(super) fn recover_explicit_parallel_sides(tree: &Tree, mates: &mut [crate::mates::Mate], occs: &[Value], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) -> HashSet<String> {
    let mut recovered = HashSet::new();
    let mut cache: HashMap<(String, String), Option<SavedSurface>> = HashMap::new();
    for mate in mates.iter_mut().filter(|m| m.kind == "Parallel" && m.side_refs.len() == 2 && m.entities.len() < 2 && m.side_refs.iter().all(|s| explicit_face_identity(&s.face).is_some())) {
        if expired() { return recovered; }
        let mut pair = Vec::new();
        let mut owners = Vec::new();
        for side in &mate.side_refs {
            let Some((chain, model)) = strict_occurrence_chain(tree, occs, &side.component) else { pair.clear(); break; };
            if model.doc_type != "PART" { pair.clear(); break; }
            let key = (model.id.clone(), side.face.clone());
            let saved = if let Some(found) = cache.get(&key) {
                *found
            } else {
                let found = open(&model.file).and_then(|part| saved_explicit_surface(&part, &side.face, expired));
                cache.insert(key, found);
                found
            };
            let Some(("plane", point, normal, None)) = saved else { pair.clear(); break; };
            if !point.iter().chain(normal.iter()).all(|v| v.is_finite()) { pair.clear(); break; }
            let Some((point, normal)) = placed_explicit_plane((point, normal), &chain) else { pair.clear(); break; };
            pair.push(Entity { kind: "plane", component: Some(side.component.clone()), face: Some(side.face.clone()), point, dir: normal, radius: None });
            owners.push(chain.first().and_then(|o| o["id"].as_i64()));
        }
        if pair.len() != 2 || owners.len() != 2 || owners[0].is_none() || owners[1].is_none() || owners[0] == owners[1] { continue; }
        if !explicit_parallel_pair_holds(&pair[0], &pair[1]) { continue; }
        if mate.entities.is_empty() || mate.entities.len() == 1 && mate.entities.iter().all(|e| pair.iter().any(|p| e.component == p.component && e.face == p.face)) {
            mate.entities = pair;
            recovered.insert(mate.name.clone());
        }
    }
    recovered
}

pub(super) fn unique_legacy_pair(aa: &[Entity], bb: &[Entity]) -> Option<(Entity, Entity)> {
    // Placement cannot identify which of several distinct faces the reference meant.
    if aa.len() != 1 || bb.len() != 1 { return None; }
    let mut pairs = aa.iter().flat_map(|x| bb.iter().filter_map(move |y| {
        (dot(x.dir, y.dir).abs() > 1.0 - 1e-6 && crate::mates::offset(x, y).abs() < 1e-3)
            .then(|| (x.clone(), y.clone()))
    }));
    let first = pairs.next()?;
    pairs.next().is_none().then_some(first)
}

pub(super) fn legacy_owner_issue(keys: &[FaceKey], owners: &HashMap<FaceKey, String>,
                      placed: &HashMap<String, Vec<i64>>) -> Option<&'static str> {
    if keys.iter().any(|k| owners.get(k).is_some_and(|p| placed.get(p).map_or(true, |v| v.len() != 1))) {
        Some("the saved external part is absent or has multiple placements")
    } else if keys.iter().any(|k| !owners.contains_key(k)) {
        Some("the saved external part reference could not be resolved safely")
    } else { None }
}

/// Recover planes from older face references using the part's own face tags. Only top-level
/// occurrences with a unique source identity are considered. A coincident pair must also be
/// unique in the saved assembly placement.
pub(super) fn recover_legacy_planes(sw: &SwFile, mates: &mut [crate::mates::Mate], occs: &[Value], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) {
    let keys: HashSet<_> = mates.iter().filter(|m| m.legacy_planes.len() == 2).flat_map(|m| m.legacy_planes.iter().copied()).collect();
    let circles: HashSet<_> = mates.iter().filter_map(|m| m.legacy_circle_cylinder.map(|(p, _)| { let mut p = p; p.sort(); p })).collect();
    let round_keys: HashSet<_> = mates.iter().filter_map(|m| m.legacy_circle_cylinder).flat_map(|(p, c)| [p[0], p[1], c]).collect();
    if keys.is_empty() && circles.is_empty() { return; }
    let Some(tree) = tree(sw) else { return };
    let Some(root) = tree.models.get(&tree.root) else { return };
    let mut placed: HashMap<String, Vec<i64>> = HashMap::new();
    for inst in &root.instances {
        let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { continue };
        let Some(path) = crate::mates::saved_path(&model.file) else { continue };
        let name = format!("{}:{}", inst.name, inst.number);
        for occ in occs.iter().filter(|o| o["parent"] == 0 && o["name"] == name) {
            if let Some(id) = occ["id"].as_i64() { placed.entry(path.clone()).or_default().push(id); }
        }
    }
    let needed: HashSet<_> = mates.iter().flat_map(|m| m.legacy_owners.values())
        .filter(|path| !placed.contains_key(*path)).cloned().collect();
    if !needed.is_empty() {
        let (mut aliases, mut complete, mut cache) = (HashMap::<String, Vec<i64>>::new(), true, HashMap::new());
        for inst in &root.instances {
            if expired() { complete = false; break; }
            let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { continue };
            let name = format!("{}:{}", inst.name, inst.number);
            let occ: Vec<_> = occs.iter().filter(|o| o["parent"] == 0 && o["name"] == name).collect();
            if occ.is_empty() { continue; }
            let Some(current) = crate::mates::saved_path(&model.file) else { complete = false; continue };
            let old = cache.entry(&inst.model).or_insert_with(|| {
                let Some(part) = open(&model.file) else { complete = false; return None };
                crate::mates::provenance_alias(&part, &current)
            });
            if let Some(old) = old.as_ref().filter(|p| needed.contains(*p)) {
                aliases.entry(old.clone()).or_default().extend(occ.iter().filter_map(|o| o["id"].as_i64()));
            }
        }
        if complete && !expired() {
            for (old, ids) in aliases {
                placed.entry(old).or_insert(ids);
            }
        }
    }
    for m in mates.iter_mut() {
        m.legacy_owner_error = None;
        let mut refs = m.legacy_planes.clone();
        if let Some((pair, cylinder)) = m.legacy_circle_cylinder { refs.extend([pair[0], pair[1], cylinder]); }
        if refs.is_empty() { continue; }
        m.legacy_owner_error = legacy_owner_issue(&refs, &m.legacy_owners, &placed).map(str::to_owned);
    }
    let mut candidates: HashMap<crate::mates::FaceKey, Vec<Entity>> = HashMap::new();
    let mut cylinders: HashMap<FaceKey, Vec<Entity>> = HashMap::new();
    let mut circular_edges: HashMap<[FaceKey; 2], Vec<Entity>> = HashMap::new();
    let mut owners: HashMap<crate::mates::FaceKey, i64> = HashMap::new();
    let mut ambiguous = HashSet::new();
    let mut by_model: HashMap<&str, (HashMap<FaceKey, Vec<([f64; 3], [f64; 3])>>, HashSet<FaceKey>, SavedRounds)> = HashMap::new();
    for inst in &root.instances {
        if expired() { return; }
        let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { continue };
        let name = format!("{}:{}", inst.name, inst.number);
        let found: Vec<_> = occs.iter().filter(|o| o["parent"] == 0 && o["name"] == name).collect();
        if found.len() != 1 { continue; }
        let occ = found[0];
        let oid = occ["id"].as_i64().unwrap_or(-1);
        let (planes, collisions, rounds) = by_model.entry(&inst.model).or_insert_with(|| open(&model.file).map_or_else(
            || (HashMap::new(), HashSet::new(), SavedRounds::default()), |part| {
                let all_keys = keys.union(&round_keys).copied().collect();
                let (p, collisions) = saved_planes(&part, &all_keys, expired);
                let r = if round_keys.is_empty() || expired() { SavedRounds::default() } else { saved_rounds(&part, &round_keys, &circles, expired) };
                (p, collisions, r)
            }));
        if expired() { return; }
        ambiguous.extend(collisions.iter().copied());
        let component = format!("{}-{}@{}", inst.name, inst.number, root.name);
        for (&key, values) in planes.iter() {
            if owners.insert(key, oid).is_some_and(|prev| prev != oid) { ambiguous.insert(key); }
            for &(p, n) in values {
                let t = &occ["transform"];
                let point = to_world(t, p, true);
                let dir = to_world(t, n, false);
                let e = Entity { kind: "plane", component: Some(component.clone()),
                    face: Some(format!("feature:{},face:{}", key.feature, key.local)), point, dir, radius: None };
                candidates.entry(key).or_default().push(e);
            }
        }
        let round_entity = |key: FaceKey, (p, d, r): Round| Entity {
            kind: "cylinder", component: Some(component.clone()), face: Some(format!("feature:{},face:{}", key.feature, key.local)),
            point: to_world(&occ["transform"], p, true), dir: to_world(&occ["transform"], d, false), radius: Some(r),
        };
        for (&key, values) in &rounds.cylinders {
            if owners.insert(key, oid).is_some_and(|prev| prev != oid) { ambiguous.insert(key); }
            cylinders.entry(key).or_default().extend(values.iter().map(|&r| round_entity(key, r)));
        }
        for (&pair, values) in &rounds.circles {
            for key in pair {
                if owners.insert(key, oid).is_some_and(|prev| prev != oid) { ambiguous.insert(key); }
            }
            circular_edges.entry(pair).or_default().extend(values.iter().map(|&r| round_entity(pair[0], r)));
        }
    }
    if expired() { return; }
    let owner_matches = |m: &crate::mates::Mate, key: &FaceKey| {
        m.legacy_owners.get(key).and_then(|p| placed.get(p)).and_then(|v| v.first())
            .is_some_and(|id| owners.get(key) == Some(id))
    };
    for m in mates.iter_mut().filter(|m| m.entities.is_empty() && m.legacy_owner_error.is_none() && m.legacy_planes.len() == 2) {
        let (a, b) = (m.legacy_planes[0], m.legacy_planes[1]);
        if !owner_matches(m, &a) || !owner_matches(m, &b) { continue; }
        if ambiguous.contains(&a) || ambiguous.contains(&b) || owners.get(&a) == owners.get(&b) { continue; }
        let (Some(aa), Some(bb)) = (candidates.get(&a), candidates.get(&b)) else { continue };
        if let Some((x, y)) = unique_legacy_pair(aa, bb) {
            m.entities = vec![x, y];
        }
    }
    for m in mates.iter_mut().filter(|m| m.entities.is_empty() && m.legacy_owner_error.is_none()) {
        let Some((mut pair, key)) = m.legacy_circle_cylinder else { continue };
        if !owner_matches(m, &pair[0]) || !owner_matches(m, &pair[1]) || !owner_matches(m, &key) { continue; }
        pair.sort();
        if pair.iter().any(|k| ambiguous.contains(k)) || ambiguous.contains(&key)
            || owners.get(&pair[0]) != owners.get(&pair[1]) || owners.get(&pair[0]) == owners.get(&key) { continue; }
        let (Some(a), Some(b)) = (circular_edges.get(&pair), cylinders.get(&key)) else { continue };
        let mut matching = a.iter().flat_map(|x| b.iter().filter_map(move |y| {
            let ra = (x.point, x.dir, x.radius?); let rb = (y.point, y.dir, y.radius?);
            coaxial(ra, rb).then(|| (x.clone(), y.clone()))
        }));
        if a.len() != 1 || b.len() != 1 { continue; }
        if let Some(pair) = matching.next() { if matching.next().is_none() { m.entities = vec![pair.0, pair.1]; } }
    }
}

/// Recover a concentric side pair when both face refs are the simple `(feature FID, local face)`
/// form and each selects exactly one saved cylinder in a unique direct occurrence. The ref omits
/// the Parasolid stamp, so this refuses a part with multiple stamps or multiple cylinder matches.
pub(super) fn recover_explicit_concentric_sides(sw: &SwFile, mates: &mut [crate::mates::Mate], occs: &[Value], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) {
    use crate::parasolid::F;
    let Some(tree) = tree(sw) else { return };
    let Some(root) = tree.models.get(&tree.root) else { return };
    let identity = |face: &str| -> Option<(u32, u32)> {
        let mut fields = face.split(',');
        if fields.next()? != "moFromSktEntSurfIdRep_c" { return None; }
        let feature = fields.next()?.parse().ok()?;
        let local = fields.next()?.parse().ok()?;
        fields.next().is_none().then_some((feature, local))
    };
    let saved_cylinder = |part: &SwFile, face: &str| -> Option<Round> {
        let (feature, local) = identity(face)?;
        let mut stamps = HashSet::new();
        let mut rounds = Vec::new();
        for (_, bytes) in crate::step::parasolid_sources(part) {
            let Ok(ps) = crate::parasolid::read(&bytes) else { continue };
            let mut names = HashMap::new();
            for f in ps.of_type("FACE") {
                let (mut a, mut hops) = (f.p("attributes_groups"), 0);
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
                        if vals.len() >= 5 && vals[1] == feature as i64 && vals[4] == local as i64 && (0..=u32::MAX as i64).contains(&vals[2]) {
                            stamps.insert(vals[2]);
                            if let Some(surf) = ps.get(f.p("surface")).filter(|s| s.name == "CYLINDER") {
                                if let Some(round) = round_surface(surf.v("pvec"), surf.v("axis"), surf.r("radius")) { rounds.push(round); }
                            }
                        }
                    }
                    a = attr.p("next");
                }
            }
        }
        (stamps.len() == 1 && rounds.len() == 1).then(|| rounds[0])
    };
    for mate in mates.iter_mut().filter(|m| m.kind == "Concentric" && m.side_refs.len() == 2 && m.entities.len() < 2) {
        let before = mate.entities.len();
        if expired() { return; }
        let mut pair = Vec::new();
        for side in &mate.side_refs {
            let root_instances: Vec<_> = root.instances.iter().filter(|i| format!("{}-{}@{}", i.name, i.number, root.name) == side.component).collect();
            if root_instances.len() != 1 || occurrence_for(occs, &side.component).is_none_or(|path| path.len() != 1) { pair.clear(); break; }
            let inst = root_instances[0];
            let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { pair.clear(); break };
            let Some(part) = open(&model.file) else { pair.clear(); break };
            let Some((p, d, r)) = saved_cylinder(&part, &side.face) else { pair.clear(); break };
            let Some(t) = placement(&inst.transform) else { pair.clear(); break };
            pair.push(Entity { kind: "cylinder", component: Some(side.component.clone()), face: Some(side.face.clone()),
                point: to_world(&t, p, true), dir: to_world(&t, d, false), radius: Some(r) });
        }
        if pair.len() != 2 { continue; }
        let (Some(ra), Some(rb)) = (pair[0].radius, pair[1].radius) else { continue };
        if !coaxial((pair[0].point, pair[0].dir, ra), (pair[1].point, pair[1].dir, rb)) { continue; }
        if mate.entities.is_empty() || mate.entities.len() == 1 && mate.entities.iter().all(|e| pair.iter().any(|p| e.component == p.component && e.face == p.face)) {
            mate.entities = pair;
        }
        if std::env::var_os("SW2SC_TRACE_EXPLICIT_MATE").is_some() {
            eprintln!("explicit-mate {} before={} after={}", mate.name, before, mate.entities.len());
        }
    }
}

/// Recover the additional two-field `moSimpleSurfIdRep_c` form. This stays separate from the
/// existing FromSkt resolver so its previously measured recoveries remain unchanged. Because
/// SimpleSurf omits the saved stamp, require exactly one matching saved FACE node, stamp and
/// cylinder per direct occurrence before checking coaxial placement.
pub(super) fn recover_explicit_simple_concentric_sides(sw: &SwFile, mates: &mut [crate::mates::Mate], occs: &[Value], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) {
    use crate::parasolid::F;
    let Some(tree) = tree(sw) else { return };
    let Some(root) = tree.models.get(&tree.root) else { return };
    let saved_cylinder = |part: &SwFile, face: &str| -> Option<Round> {
        let (feature, local) = explicit_face_identity(face)?;
        let (mut stamps, mut matches) = (HashSet::new(), 0usize);
        let mut rounds = Vec::new();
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
                if !face_stamps.is_empty() {
                    matches += 1;
                    stamps.extend(face_stamps);
                    if let Some(surf) = ps.get(f.p("surface")).filter(|s| s.name == "CYLINDER") {
                        if let Some(round) = round_surface(surf.v("pvec"), surf.v("axis"), surf.r("radius")) { rounds.push(round); }
                    }
                }
            }
        }
        unique_saved_round(&stamps, matches, &rounds)
    };
    for mate in mates.iter_mut().filter(|m| m.kind == "Concentric" && m.side_refs.len() == 2 && m.entities.len() < 2
        && m.side_refs.iter().any(|s| s.face.starts_with("moSimpleSurfIdRep_c,"))) {
        if expired() { return; }
        let mut pair = Vec::new();
        for side in &mate.side_refs {
            let root_instances: Vec<_> = root.instances.iter().filter(|i| format!("{}-{}@{}", i.name, i.number, root.name) == side.component).collect();
            if root_instances.len() != 1 || occurrence_for(occs, &side.component).is_none_or(|path| path.len() != 1) { pair.clear(); break; }
            let inst = root_instances[0];
            let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { pair.clear(); break };
            let Some(part) = open(&model.file) else { pair.clear(); break };
            let Some((p, d, r)) = saved_cylinder(&part, &side.face) else { pair.clear(); break };
            let Some(t) = placement(&inst.transform) else { pair.clear(); break };
            pair.push(Entity { kind: "cylinder", component: Some(side.component.clone()), face: Some(side.face.clone()),
                point: to_world(&t, p, true), dir: to_world(&t, d, false), radius: Some(r) });
        }
        if pair.len() != 2 { continue; }
        let (Some(ra), Some(rb)) = (pair[0].radius, pair[1].radius) else { continue };
        if !coaxial((pair[0].point, pair[0].dir, ra), (pair[1].point, pair[1].dir, rb)) { continue; }
        if mate.entities.is_empty() || mate.entities.len() == 1 && mate.entities.iter().all(|e| pair.iter().any(|p| e.component == p.component && e.face == p.face)) {
            mate.entities = pair;
        }
    }
}

/// Recover a coincident pair from two direct explicit face references whose saved identity
/// resolves to one planar or cylindrical face in each placed part.
pub(super) fn recover_explicit_coincident_sides(sw: &SwFile, mates: &mut [crate::mates::Mate], occs: &[Value], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) {
    let Some(tree) = tree(sw) else { return };
    let Some(root) = tree.models.get(&tree.root) else { return };
    let mut cache: HashMap<(String, String), Option<SavedSurface>> = HashMap::new();
    for mate in mates.iter_mut().filter(|m| m.kind == "Coincident" && m.side_refs.len() == 2 && m.entities.len() < 2) {
        if expired() { return; }
        let mut pair = Vec::new();
        for side in &mate.side_refs {
            if explicit_face_identity(&side.face).is_none()
                || occurrence_for(occs, &side.component).is_none_or(|path| path.len() != 1) { pair.clear(); break; }
            let instances: Vec<_> = root.instances.iter().filter(|i| format!("{}-{}@{}", i.name, i.number, root.name) == side.component).collect();
            if instances.len() != 1 { pair.clear(); break; }
            let inst = instances[0];
            let Some(model) = tree.models.get(&inst.model).filter(|m| m.doc_type == "PART") else { pair.clear(); break };
            let key = (format!("{}", inst.model), side.face.clone());
            let saved = if let Some(found) = cache.get(&key) {
                *found
            } else {
                let found = open(&model.file).and_then(|part| saved_explicit_surface(&part, &side.face, expired));
                cache.insert(key, found);
                found
            };
            let Some((kind, point, dir, radius)) = saved else { pair.clear(); break };
            let Some(t) = placement(&inst.transform) else { pair.clear(); break };
            pair.push(Entity { kind, component: Some(side.component.clone()), face: Some(side.face.clone()),
                point: to_world(&t, point, true), dir: to_world(&t, dir, false), radius });
        }
        if pair.len() != 2 { continue; }
        let compatible = mate.entities.is_empty() || mate.entities.len() == 1
            && mate.entities.iter().all(|e| pair.iter().any(|p| p.component == e.component && p.face == e.face));
        if compatible { mate.entities = pair; }
    }
}

/// The source distance between two placed planes, in millimetres, must match the saved mate.
pub(super) fn distance_planes_match(a: &Entity, b: &Entity, value: f64, tolerance_mm: f64) -> bool {
    let parallel = dot(a.dir, b.dir).abs() > 1.0 - 1e-6;
    let separation = dot([0, 1, 2].map(|k| b.point[k] - a.point[k]), a.dir).abs();
    parallel && (separation - value.abs()).abs() <= tolerance_mm
}

/// Recover Distance sides only from the two ordered saved face/component references. Each face
/// identity must resolve uniquely through the shared saved-surface reader and its full placed
/// occurrence path must be unique. The saved dimension also has to match the placed planes.
pub(super) fn recover_explicit_distance_sides(sw: &SwFile, mates: &mut [crate::mates::Mate], open: &mut dyn FnMut(&str) -> Option<SwFile>, expired: &dyn Fn() -> bool) {
    let Some(tree) = tree(sw) else { return };
    let mut cache: HashMap<(String, Option<usize>, String), Option<SavedSurface>> = HashMap::new();
    let mut resolve_side = |component: &str, face: &str| -> Option<Entity> {
        if explicit_face_identity(face).is_none() { return None; }
        let mut model = tree.models.get(&tree.root)?;
        let mut transforms = Vec::new();
        for segment in component.split('/') {
            if expired() { return None; }
            let (occurrence, owner) = segment.rsplit_once('@')?;
            let (name, number) = occurrence.rsplit_once('-')?;
            let number = number.parse::<i64>().ok()?;
            if !owner.eq_ignore_ascii_case(&model.name) { return None; }
            let mut instances = model.instances.iter().filter(|i| i.name == name && i.number == number);
            let instance = instances.next()?;
            if instances.next().is_some() || instance.suppressed { return None; }
            transforms.push(placement(&instance.transform)?);
            model = tree.models.get(&instance.model)?;
        }
        if model.doc_type != "PART" { return None; }
        let key = (model.id.clone(), model.configuration_id, face.to_string());
        let saved = if let Some(found) = cache.get(&key) {
            *found
        } else {
            let found = open(&model.file).and_then(|mut part| {
                if let Some(id) = model.configuration_id {
                    if !crate::step::keep_configuration(&mut part, id) { return None; }
                }
                saved_explicit_surface(&part, face, expired)
            });
            cache.insert(key, found);
            found
        }?;
        let (kind, mut point, mut dir, radius) = saved;
        if kind != "plane" || radius.is_some() { return None; }
        for transform in transforms.iter().rev() {
            point = to_world(transform, point, true);
            dir = to_world(transform, dir, false);
        }
        let length = dot(dir, dir).sqrt();
        if !length.is_finite() || length < 1e-12 { return None; }
        dir = dir.map(|v| v / length);
        Some(Entity { kind: "plane", component: Some(component.to_string()), face: Some(face.to_string()), point, dir, radius: None })
    };
    for mate in mates.iter_mut().filter(|m| m.kind == "Distance" && m.side_refs.len() == 2 && m.entities.len() < 2) {
        if expired() { return; }
        let Some(value) = mate.value.filter(|v| v.is_finite()) else { continue };
        let a = &mate.side_refs[0];
        let Some(a_entity) = resolve_side(&a.component, &a.face) else { continue };
        let b = &mate.side_refs[1];
        let Some(b_entity) = resolve_side(&b.component, &b.face) else { continue };
        if !mate.entities.iter().all(|e| mate.side_refs.iter().any(|s| e.component.as_deref() == Some(s.component.as_str()) && e.face.as_deref() == Some(s.face.as_str()))) { continue; }
        if distance_planes_match(&a_entity, &b_entity, value, 0.001) {
            mate.entities = vec![a_entity, b_entity];
        }
    }
}
