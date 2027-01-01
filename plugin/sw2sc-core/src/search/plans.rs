use super::*;

pub(super) type Sink<'s> = dyn FnMut(&mut Ctx, Value) -> bool + 's;

/// The Cartesian product of `sizes` (each index running 0..size), in itertools.product's order,
/// one combination at a time: a part with many sketches has far more plane combinations than the
/// search ever tries (8 planes each for 11 sketches: 8.6 billion), so they are never all held at
/// once.
pub(super) struct Product {
    pub(super) sizes: Vec<usize>,
    pub(super) next: Option<Vec<usize>>,
    pub(super) last: Vec<usize>,
}

impl Product {
    pub(super) fn new(sizes: Vec<usize>) -> Self {
        let next = (!sizes.contains(&0)).then(|| vec![0; sizes.len()]);
        Product { sizes, next, last: Vec::new() }
    }

    /// Go on past every combination that starts as the last one did, up to index `k` (None: past
    /// all of them).
    pub(super) fn skip_past(&mut self, k: Option<usize>) {
        self.next = k.and_then(|k| self.after(&self.last, k));
    }

    /// The combination after all those that start as `cur` does, up to index `k`.
    pub(super) fn after(&self, cur: &[usize], k: usize) -> Option<Vec<usize>> {
        let mut n = cur.to_vec();
        n.iter_mut().skip(k + 1).for_each(|v| *v = 0);
        for j in (0..=k).rev() {
            n[j] += 1;
            if n[j] < self.sizes[j] {
                return Some(n);
            }
            n[j] = 0;
        }
        None
    }
}

impl Iterator for Product {
    type Item = Vec<usize>;
    fn next(&mut self) -> Option<Vec<usize>> {
        let cur = self.next.take()?;
        // the last index runs fastest
        self.next = cur.len().checked_sub(1).and_then(|k| self.after(&cur, k));
        self.last.clone_from(&cur);
        Some(cur)
    }
}

/// A frame for each sketch, one set at a time: the full Cartesian product of their orders, with
/// recent sketch frame changes tried before it where `guided`.
pub(super) struct PlaneSets {
    pub(super) orders: Vec<Vec<usize>>,
    pub(super) early: std::vec::IntoIter<Vec<usize>>,
    pub(super) seen: HashSet<Vec<usize>>,
    pub(super) product: Product,
    pub(super) in_product: bool,
}

impl PlaneSets {
    pub(super) fn new(orders: &[Vec<usize>], guided: bool) -> Self {
        let mut early = Vec::new();
        let mut seen = HashSet::new();
        let base: Option<Vec<usize>> = orders.iter().map(|o| o.first().copied()).collect();
        if let Some(base) = base.filter(|_| guided) {
            // The frame order already ranks the evidence. Try the best complete assignment first,
            // then the next-ranked alternatives of recent sketches before less likely frames.
            let changes: Vec<_> = orders.iter().enumerate().rev()
                .flat_map(|(i, o)| o.iter().skip(1).map(move |&k| (i, k))).take(64).collect();
            if seen.insert(base.clone()) { early.push(base.clone()); }
            for &(i, k) in &changes {
                let mut pc = base.clone(); pc[i] = k;
                if seen.insert(pc.clone()) { early.push(pc); }
            }
            for (i, k, j, v) in changes.iter().enumerate().flat_map(|(a, &(i, k))| {
                changes.iter().skip(a + 1).filter(move |&&(j, _)| i != j).map(move |&(j, v)| (i, k, j, v))
            }).take(32) {
                let mut pc = base.clone(); pc[i] = k; pc[j] = v;
                if seen.insert(pc.clone()) { early.push(pc); }
            }
        }
        PlaneSets {
            orders: orders.to_vec(),
            early: early.into_iter(),
            seen,
            product: Product::new(orders.iter().map(Vec::len).collect()),
            in_product: false,
        }
    }

    /// Go on past every set with the last one's frames for the sketches up to `k` (None: for none
    /// of them, so past all sets). With many sketches after them those are billions of sets, which
    /// skipped one by one used up the whole time.
    pub(super) fn skip_past(&mut self, k: Option<usize>) {
        if self.in_product {
            self.product.skip_past(k);
        } else if k.is_none() {
            self.early = Vec::new().into_iter();
            self.product.next = None;
        }
    }
}

impl Iterator for PlaneSets {
    type Item = Vec<usize>;
    fn next(&mut self) -> Option<Vec<usize>> {
        if let Some(pc) = self.early.next() {
            return Some(pc);
        }
        self.in_product = true;
        loop {
            let pc: Vec<usize> = self.product.next()?.iter().zip(&self.orders).map(|(&k, o)| o[k]).collect();
            if !self.seen.contains(&pc) {
                return Some(pc);
            }
        }
    }
}

/// The choices a search stopped short with: each arc choice, frame and revolve choice made before
/// the feature it stopped at. What is built up to there depends only on those, so whatever is
/// chosen later stops there too.
pub(super) struct Stuck {
    pub(super) arcs: Vec<(String, Option<Vec<usize>>)>,
    pub(super) frames: Vec<(usize, usize)>,
    pub(super) revolves: Vec<(usize, usize)>,
}

pub(super) type ArcChoice = [(String, Vec<usize>)];

pub(super) fn arcs_of<'a>(ac: &'a ArcChoice, key: &str) -> Option<&'a Vec<usize>> {
    ac.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

impl Stuck {
    pub(super) fn holds(&self, pc: &[usize], ac: &ArcChoice, rc: &[usize]) -> bool {
        self.frames.iter().all(|&(j, v)| pc[j] == v)
            && self.revolves.iter().all(|&(j, v)| rc[j] == v)
            && self.arcs.iter().all(|(k, v)| arcs_of(ac, k) == v.as_ref())
    }

    /// The last sketch whose frame it depends on.
    pub(super) fn last_frame(&self) -> Option<usize> {
        self.frames.iter().map(|x| x.0).max()
    }
}

pub(super) fn plane_source_rank(source: &str) -> usize {
    // A preceding reference may belong to the previous feature.
    usize::from(source.starts_with("plane reference before it:"))
}

/// Whether the sketch's own transform puts its profile in the part where the
/// face-derived frames put most of it outside. This only orders the search.
pub(super) fn kept_plane_worth_trying(sk: &Sketch, lo: [f64; 3], hi: [f64; 3]) -> bool {
    let Some(kept) = sk.kept_plane.as_ref() else { return false };
    let pts = drawn_points(sk);
    if pts.is_empty() || sk.planes.is_empty() { return false; }
    let tol = REL * (0..3).map(|i| hi[i] - lo[i]).fold(1.0_f64, f64::max) + 1e-6;
    let outside = |([x, y, _], t): &crate::features::Frame| {
        pts.iter().filter(|(u, v)| (0..3).any(|i| {
            let w = (t[i] + u * x[i] + v * y[i]) * 1000.0;
            !w.is_finite() || w < lo[i] - tol || w > hi[i] + tol
        })).count()
    };
    outside(kept) == 0 && sk.planes.iter().all(|(p, _)| 2 * outside(p) > pts.len())
}

/// Offer a stored sketch transform early when every face-derived frame places
/// most of the profile outside the part's box. Keep all the original choices.
pub(super) fn prefer_kept_planes(feats: &mut [Feature], lo: [f64; 3], hi: [f64; 3]) {
    for sk in feats.iter_mut().filter_map(|f| f.sketch.as_mut()) {
        if !kept_plane_worth_trying(sk, lo, hi) { continue; }
        if let Some(frame) = sk.kept_plane {
            sk.planes.retain(|(p, _)| !same_frame(p, &frame));
            sk.planes.push((frame, SKETCH_TRANSFORM.to_string()));
        }
    }
}

/// Where a sketch's drawn curves run through: the ends of its lines and arcs, its splines' points,
/// the centres of its circles and ellipses. An arc's own centre and the points kept for relations
/// can lie far off the part on the right plane. A sketch without such curves (a hole's) gives all
/// its points but those kept for relations only.
pub(super) fn drawn_points(sk: &Sketch) -> Vec<(f64, f64)> {
    let mut ids: HashSet<u32> = HashSet::new();
    ids.extend(sk.lines.iter().enumerate().filter(|(n, _)| !sk.construction.contains(n)).flat_map(|(_, l)| [l.0, l.1]));
    ids.extend(sk.arcs.iter().enumerate().filter(|(n, _)| !sk.construction_arcs.contains(n) && !sk.arc_construction.contains(n)).flat_map(|(_, a)| [a.0, a.1]));
    ids.extend(sk.circles.iter().enumerate().filter(|(n, _)| !sk.construction_circles.contains(n)).map(|(_, c)| c.0));
    ids.extend(sk.splines.iter().flatten());
    ids.extend(sk.ellipses.iter().map(|e| e.0).chain(sk.conics.iter().flat_map(|c| [c.0, c.1])));
    let at = |keep: &dyn Fn(&u32) -> bool| sk.points.iter().filter(|(p, _)| keep(p)).map(|(_, at)| *at).collect::<Vec<_>>();
    let drawn = at(&|p| ids.contains(p));
    if drawn.is_empty() { at(&|p| !sk.raw_only.contains(p)) } else { drawn }
}

/// A candidate frame lies in a planar reference face. This only orders frames
/// already read from the file; every other frame remains a search candidate.
pub(super) fn plane_has_reference_support(frame: &crate::features::Frame, planes: &[([f64; 3], f64)]) -> bool {
    let ([_, _, n], origin) = frame;
    let length = dot(n, n).sqrt();
    if !length.is_finite() || length < 1e-12 || origin.iter().any(|v| !v.is_finite()) { return false }
    let normal = n.map(|v| v / length);
    let offset = 1000.0 * dot(&normal, origin);
    planes.iter().any(|(n, d)| {
        let length = dot(n, n).sqrt();
        if !length.is_finite() || length < 1e-12 || !d.is_finite() { return false }
        let alignment = dot(&normal, n) / length;
        (alignment.abs() - 1.0).abs() < 1e-8 && (offset - alignment.signum() * d / length).abs() < 1e-3
    })
}

#[cfg(test)]
mod plane_support_tests {
    use super::*;

    #[test]
    fn support_requires_parallel_coincident_planes() {
        let frame = ([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]], [0., 0., 0.13]);
        assert!(plane_has_reference_support(&frame, &[([0., 0., -1.], -130.)]));
        assert!(!plane_has_reference_support(&frame, &[([0., 0., 1.], 100.)]));
        assert!(!plane_has_reference_support(&frame, &[([1., 0., 0.], 130.)]));
        assert!(!plane_has_reference_support(&frame, &[]));
    }
}

/// A blind first extrusion's box centre lies halfway along its normal for
/// axis-aligned frames. Use a close match to order planes, keeping every
/// candidate available when the stored centre cannot distinguish them.
pub(super) fn first_extrude_plane_matches(feats: &[Feature], sketch: &str, frame: &crate::features::Frame) -> bool {
    let Some(f) = feats.iter().find(|f| !matches!(f.kind.as_str(), "sketch" | "plane" | "absorbed" | "sheetrule")) else { return false };
    if f.kind != "boss" || f.profile.as_deref() != Some(sketch) || f.through_all || f.both_ways || matches!(f.end_type, Some(2..=5)) { return false; }
    let (Some(center), Some(depth)) = (f.bbox_center_mm, f.depth_mm.filter(|d| d.is_finite() && *d > 0.0)) else { return false };
    let ([_, _, normal], origin) = frame;
    let norm = dot(normal, normal).sqrt();
    if !norm.is_finite() || norm < 1e-9 || normal.iter().filter(|v| v.abs() / norm > 1e-9).count() != 1 {
        return false;
    }
    let offset = dot(&std::array::from_fn(|i| center[i] - origin[i] * 1000.0), normal) / norm;
    let half = if f.mid_plane { 0.0 } else { depth / 2.0 };
    (offset.abs() - half).abs() <= 0.05_f64.max(depth * 1e-5)
}

/// The sign of a corroborated centre also orders the two extrusion directions.
pub(super) fn first_extrude_directions(feats: &[Feature], sketch: &str, frame: &crate::features::Frame) -> [&'static str; 3] {
    let normal_order = ["positive", "negative", "symmetric"];
    if !first_extrude_plane_matches(feats, sketch, frame) { return normal_order; }
    let Some(f) = feats.iter().find(|f| !matches!(f.kind.as_str(), "sketch" | "plane" | "absorbed" | "sheetrule")) else { return normal_order };
    let Some(center) = f.bbox_center_mm else { return normal_order };
    let ([_, _, normal], origin) = frame;
    let offset = dot(&std::array::from_fn(|i| center[i] - origin[i] * 1000.0), normal);
    if !f.mid_plane && offset < -0.05 { ["negative", "positive", "symmetric"] } else { normal_order }
}

/// For a referenced end face, prefer a directly recorded sketch face to an
/// inferred in-plane offset when the first blind extrusion's plane is known.
/// The other frames remain available if the rebuild does not match.
pub(super) fn end_face_plane_rank(feats: &[Feature], sketch: &str, source: &str) -> usize {
    let referenced = feats.iter().any(|f| matches!(f.kind.as_str(), "boss" | "cut") && f.profile.as_deref() == Some(sketch)
        && f.end_face.is_some() && matches!(f.end_type, Some(4 | 5)));
    if !referenced { return 0; }
    let Some(first) = feats.iter().find(|f| !matches!(f.kind.as_str(), "sketch" | "plane" | "absorbed" | "sheetrule")) else { return 0; };
    let Some(first_profile) = first.profile.as_deref() else { return 0; };
    let corroborated = feats.iter().find(|f| f.name == first_profile).and_then(|f| f.sketch.as_ref())
        .is_some_and(|sk| sk.planes.iter().any(|(frame, _)| first_extrude_plane_matches(feats, first_profile, frame)));
    let face_source = |how: &str| how.starts_with("face it is on") || how.starts_with("face the sketch is on");
    let direct = |how: &str| face_source(how) && !how.contains("its offset in the plane's axes");
    let has_direct = feats.iter().find(|f| f.name == sketch).and_then(|f| f.sketch.as_ref())
        .is_some_and(|sk| sk.planes.iter().any(|(_, how)| direct(how)));
    usize::from(corroborated && has_direct && face_source(source) && source.contains("its offset in the plane's axes"))
}

/// Compare a recorded feature center with the rebuilt prefix's box center.
/// The record can describe a different extent for some end conditions, so
/// this is only a search preference. Missing or invalid data gives no advice.
pub(super) fn prefix_center_matches(f: &Feature, r: &Eval) -> Option<bool> {
    if !matches!(f.kind.as_str(), "boss" | "cut") {
        return None;
    }
    let (center, lo, hi) = (f.bbox_center_mm?, r.lo?, r.hi?);
    if !(0..3).all(|i| center[i].is_finite() && lo[i].is_finite() && hi[i].is_finite() && hi[i] >= lo[i]) {
        return None;
    }
    let size = (0..3).map(|i| hi[i] - lo[i]).fold(1.0_f64, f64::max);
    let tol = 0.05_f64.max(size * 1e-5);
    Some((0..3).all(|i| (lo[i] + (hi[i] - lo[i]) * 0.5 - center[i]).abs() <= tol))
}

/// A later cut can trim a temporary box. Retain a prefix outside the final
/// box only when its recorded box center agrees and the first blind extrusion
/// has an independently corroborated sketch plane. The final shape is still checked.
pub(super) fn temporary_box_matches_record(feats: &[Feature], planes: &HashMap<String, usize>, f: &Feature, r: &Eval, can_trim: bool) -> bool {
    if !can_trim || prefix_center_matches(f, r) != Some(true) { return false; }
    let Some(first) = feats.iter().find(|x| !matches!(x.kind.as_str(), "sketch" | "plane" | "absorbed" | "sheetrule")) else { return false; };
    let Some(profile) = first.profile.as_ref() else { return false; };
    let Some(sk) = feats.iter().find(|x| &x.name == profile).and_then(|x| x.sketch.as_ref()) else { return false; };
    let choice = planes.get(profile).copied().unwrap_or(0);
    let Some((frame, _)) = sk.planes.get(choice) else { return false; };
    first_extrude_plane_matches(feats, profile, frame)
}

/// Whether the first extrusion's outline is longer than the part's box from corner to corner,
/// with a cut to come that can trim it.
pub(super) fn first_outline_outgrows(feats: &[Feature], rf: Option<&Eval>) -> bool {
    let Some((lo, hi)) = rf.and_then(|r| r.lo.zip(r.hi)) else { return false };
    let mut solid = feats.iter().filter(|f| !matches!(f.kind.as_str(), "sketch" | "plane" | "absorbed"));
    let Some(first) = solid.next().filter(|f| f.kind == "boss") else { return false };
    let Some(sk) = feats.iter().find(|x| Some(&x.name) == first.profile.as_ref()).and_then(|x| x.sketch.as_ref()) else { return false };
    if !solid.any(|f| f.kind == "cut") || feats.iter().any(|f| f.kind == "scale") {
        return false;
    }
    let points = drawn_points(sk);
    let across = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt();
    points.iter().enumerate().any(|(k, a)| points[..k].iter().any(|b| (a.0 - b.0).hypot(a.1 - b.1) * 1000.0 > across * (1.0 + REL)))
}

pub(super) fn helix_needs_solid_reference(feats: &[Feature], rf: &Eval) -> bool {
    // A coil is a solid. An open reference cannot pass the solid/volume gate.
    let sketch = |name: &Option<String>| name.as_ref().and_then(|n| feats.iter()
        .find(|g| g.kind == "sketch" && g.name == *n)).and_then(|g| g.sketch.as_ref());
    rf.volume.is_none_or(|v| v == 0.0) && feats.iter().any(|f| {
        matches!(f.kind.as_str(), "sweep" | "sweepcut") && f.helix.is_some()
            && sketch(&f.path).is_some_and(|s| !s.circles.is_empty())
            && sketch(&f.profile).is_some_and(|s| !design::profile_loops(s).is_empty())
    })
}

/// Why no rebuild can match a reference that opens without a volume: the tree makes a solid, and a
/// solid never matches loose surfaces. Where the part's own geometry is written as a closed solid,
/// that it opens as surfaces is a fault of its own. A surface part whose tree deletes bodies can
/// still end as surfaces.
pub(super) fn reference_has_no_volume(feats: &[Feature], reference: &Value, rf: &Eval) -> Option<&'static str> {
    let any = |kinds: &[&str]| feats.iter().any(|f| kinds.contains(&f.kind.as_str()));
    if rf.volume.is_some_and(|v| v != 0.0) || !any(&["boss", "revolve", "sweep", "loft", "rib", "sheetbase"]) {
        return None;
    }
    let closed = reference["features"].as_array().into_iter().flatten().filter_map(|f| f["step"].as_str())
        .any(|s| s.contains("MANIFOLD_SOLID_BREP") || s.contains("BREP_WITH_VOIDS"));
    if closed {
        Some("the part's own solid: SolidCraft opens it as surfaces, without a volume, though the file holds a closed solid (a fault in the geometry as written, not in the feature tree)")
    } else if any(&["deletebody", "split", "surfcut"]) {
        None
    } else {
        Some("the part's own geometry: it is surfaces without a volume, which a tree that makes a solid can't match")
    }
}
