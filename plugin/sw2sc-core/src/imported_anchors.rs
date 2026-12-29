//! Sketch construction points on recorded model edges can refer to midpoints of an imported body.
//! Keep those references live only when the sketch records and the imported STEP agree.

use std::collections::{HashMap, HashSet};
use serde_json::{json, Value};
use crate::features::{Feature, Sketch};

const SKETCH_TOL_M: f64 = 1e-9;
const MATCH_TOL_MM: f64 = 1e-6;

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// Pairs of detached construction-line ends that the source relates to model-edge circles.
/// A point on a drawn curve, or one with an ambiguous handle or circle, stays as drawn.
pub(crate) fn candidates(sk: &Sketch) -> Vec<(u32, u32)> {
    let mut drawn = HashSet::new();
    for &(a, b) in &sk.lines { drawn.extend([a, b]); }
    for &(a, b, c) in &sk.arcs { drawn.extend([a, b, c]); }
    for &(c, _) in &sk.circles { drawn.insert(c); }
    for &(c, m, _) in &sk.ellipses { drawn.extend([c, m]); }
    for &(a, b, c, _) in &sk.conics { drawn.extend([a, b, c]); }
    for s in &sk.splines { drawn.extend(s.iter().copied()); }
    drawn.extend(sk.circle_markers.iter().copied());
    let mut on_edge = HashSet::new();
    for rel in sk.relations.iter().filter(|r| r.kind == 12) {
        for group in &rel.groups {
            let points: Vec<_> = group.iter().filter(|h| h.cls == "point").collect();
            let arcs: Vec<_> = group.iter().filter(|h| h.cls == "arc").collect();
            if points.len() != 1 || arcs.len() > 1 || group.len() != points.len() + arcs.len() { continue; }
            let Some(Some(pid)) = sk.raw_point_ids.get(points[0].id as usize) else { continue };
            if drawn.contains(pid) || !matches!(sk.point_flags.get(pid), Some(1 | 2)) { continue; }
            let Some(&p) = sk.points.get(pid) else { continue };
            let circles: Vec<_> = sk.record_circles.iter().enumerate().filter_map(|(i, rec)| {
                let &(c, r, true) = rec.as_ref()? else { return None };
                let (&c, &r) = (sk.points.get(&c)?, sk.points.get(&r)?);
                ((distance(p, c) - distance(r, c)).abs() < SKETCH_TOL_M).then_some(i)
            }).collect();
            if circles.len() == 1 && arcs.first().is_none_or(|h| h.id as usize == circles[0]) {
                on_edge.insert(*pid);
            }
        }
    }
    sk.record_lines.iter().filter_map(|rec| {
        let &(a, b, false, true) = rec.as_ref()? else { return None };
        (a != b && on_edge.contains(&a) && on_edge.contains(&b)).then_some((a, b))
    }).collect()
}

/// Imports whose following sketch has the recorded construction references above.
pub(crate) fn source_imports(feats: &[Feature]) -> Vec<String> {
    let mut current: Option<&str> = None;
    let mut imports = Vec::new();
    for f in feats {
        match f.kind.as_str() {
            "import" => current = f.import_body.as_ref().map(|_| f.name.as_str()),
            "sketch" => {
                if current.is_some() && f.sketch.as_ref().is_some_and(|s| !candidates(s).is_empty()) {
                    if let Some(name) = current {
                        if !imports.iter().any(|n| n == name) { imports.push(name.to_string()); }
                    }
                }
            }
            "plane" | "absorbed" => (),
            _ => current = None,
        }
    }
    imports
}

/// An edge's own spline, in model millimetres.
struct SplineEdge {
    degree: usize,
    controls: Vec<[f64; 3]>,
    knots: Vec<f64>,
    middle: std::cell::OnceCell<Option<[f64; 3]>>,
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt()
}

impl SplineEdge {
    /// Match SolidCraft's length-based point_along at one half of an open spline.
    fn middle(&self) -> Option<[f64; 3]> {
        *self.middle.get_or_init(|| self.compute_middle())
    }

    fn compute_middle(&self) -> Option<[f64; 3]> {
        let c = crate::nurbs::Curve::new(self.degree, self.knots.clone(),
            self.controls.iter().map(|p| p.to_vec()).collect(), None).ok()?;
        let (lo, hi) = c.domain();
        let at = |t: f64| { let p = c.at(t); [p[0], p[1], p[2]] };
        let samples: Vec<_> = (0..=64).map(|i| at(lo + (hi - lo) * i as f64 / 64.0)).collect();
        let lengths: Vec<_> = samples.windows(2).map(|w| dist3(w[0], w[1])).collect();
        let mut left = lengths.iter().sum::<f64>() / 2.0;
        if !left.is_finite() || left <= 1e-12 { return None; }
        for (i, length) in lengths.iter().enumerate() {
            if left <= *length {
                let frac = if *length > 0.0 { left / length } else { 0.0 };
                return Some(at(lo + (hi - lo) * (i as f64 + frac) / 64.0));
            }
            left -= length;
        }
        None
    }
}

fn refs(s: &str) -> Vec<u64> {
    s.split('#').skip(1).filter_map(|q| q.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()).collect()
}

/// Read only complete non-rational spline edges of our own STEP writer. The edge endpoints
/// must agree with the spline ends. Surfaces and unattached spline geometry are excluded.
fn read_spline_edges(step: &str) -> Option<Vec<SplineEdge>> {
    use std::sync::OnceLock;
    use regex::Regex;
    static PAT: OnceLock<Regex> = OnceLock::new();
    let pat = PAT.get_or_init(|| Regex::new(r"^B_SPLINE_CURVE_WITH_KNOTS\('',(\d+),\(([^()]*)\),\.UNSPECIFIED\.,\.F\.,\.F\.,\(([^()]*)\),\(([^()]*)\),\.UNSPECIFIED\.\);$").unwrap());
    if step.len() > 128 * 1024 * 1024 { return None; }
    let mut points = HashMap::new();
    let mut vertices = HashMap::new();
    let mut edges = Vec::new();
    let mut splines = HashMap::new();
    let mut solids = 0;
    for line in step.lines() {
        let Some((id, item)) = line.strip_prefix('#').and_then(|s| s.split_once('=')) else { continue };
        let id: u64 = id.parse().ok()?;
        if item.starts_with("SHELL_BASED_SURFACE_MODEL(") { return None; }
        if item.starts_with("MANIFOLD_SOLID_BREP(") || item.starts_with("BREP_WITH_VOIDS(") { solids += 1; }
        else if let Some(coords) = item.strip_prefix("CARTESIAN_POINT('',(").and_then(|s| s.strip_suffix("));")) {
            let p: Vec<_> = coords.split(',').map(str::parse::<f64>).collect::<Result<_, _>>().ok()?;
            if p.len() == 3 && p.iter().all(|v| v.is_finite()) { points.insert(id, [p[0], p[1], p[2]]); }
        } else if item.starts_with("VERTEX_POINT(") {
            let r = refs(item); if r.len() == 1 { vertices.insert(id, r[0]); }
        } else if item.starts_with("EDGE_CURVE(") {
            let r = refs(item); if r.len() == 3 { edges.push((r[0], r[1], r[2])); }
        } else if item.starts_with("B_SPLINE_CURVE_WITH_KNOTS(") {
            splines.insert(id, item);
        }
    }
    if solids != 1 { return None; }
    let mut result = Vec::new();
    let mut used = HashSet::new();
    for (a, b, c) in edges {
        if !used.insert(c) { continue; }
        let Some(cap) = splines.get(&c).and_then(|s| pat.captures(s)) else { continue };
        let Ok(degree) = cap[1].parse::<usize>() else { continue };
        let ids = refs(&cap[2]);
        if !(1..=7).contains(&degree) || ids.len() <= degree || ids.len() > 512 { continue; }
        let Some(controls) = ids.iter().map(|p| points.get(p).copied()).collect::<Option<Vec<_>>>() else { continue };
        let ms: Option<Vec<usize>> = cap[3].split(',').map(|n| n.parse().ok().filter(|m| *m > 0 && *m <= 8)).collect();
        let ks: Option<Vec<f64>> = cap[4].split(',').map(|n| n.parse::<f64>().ok().filter(|x| x.is_finite())).collect();
        let (Some(ms), Some(ks)) = (ms, ks) else { continue };
        if ms.len() != ks.len() || ks.windows(2).any(|w| w[0] >= w[1]) || ms.iter().sum::<usize>() != ids.len() + degree + 1 { continue; }
        let ends = (vertices.get(&a).and_then(|p| points.get(p)), vertices.get(&b).and_then(|p| points.get(p)));
        let (Some(&a), Some(&b)) = ends else { continue };
        let (first, last) = (controls[0], *controls.last().unwrap());
        if !((dist3(a, first) < MATCH_TOL_MM && dist3(b, last) < MATCH_TOL_MM)
            || (dist3(b, first) < MATCH_TOL_MM && dist3(a, last) < MATCH_TOL_MM)) { continue; }
        let knots = ks.iter().zip(ms).flat_map(|(k, m)| std::iter::repeat_n(*k, m)).collect();
        result.push(SplineEdge { degree, controls, knots, middle: std::cell::OnceCell::new() });
    }
    Some(result)
}

fn spline_edges(step: &str) -> Option<std::rc::Rc<Vec<SplineEdge>>> {
    use std::cell::RefCell;
    use std::rc::Rc;
    thread_local! {
        static LAST: RefCell<Option<(String, Rc<Vec<SplineEdge>>)>> = const { RefCell::new(None) };
    }
    LAST.with(|last| {
        if let Some((_, edges)) = last.borrow().as_ref().filter(|(s, _)| s == step) {
            return Some(Rc::clone(edges));
        }
        let edges = Rc::new(read_spline_edges(step)?);
        *last.borrow_mut() = Some((step.to_owned(), Rc::clone(&edges)));
        Some(edges)
    })
}

fn world(g: &Value, p: &Value) -> Option<[f64; 3]> {
    let plane = g.get("plane")?.get("plane")?;
    let (u, v) = (p["pos"][0].as_f64()?, p["pos"][1].as_f64()?);
    let mut at = [0.0; 3];
    for k in 0..3 {
        at[k] = plane["origin"][k].as_f64()? + u * plane["x_dir"][k].as_f64()? + v * plane["y_dir"][k].as_f64()?;
    }
    at.iter().all(|v| v.is_finite()).then_some(at)
}

/// Project a spline's controls into the sketch only when the entire edge lies in its plane.
fn project(g: &Value, edge: &SplineEdge) -> Option<Vec<[f64; 2]>> {
    let plane = g.get("plane")?.get("plane")?;
    let axis = |key: &str| -> Option<[f64; 3]> {
        Some([plane[key][0].as_f64()?, plane[key][1].as_f64()?, plane[key][2].as_f64()?])
    };
    let (o, x, y) = (axis("origin")?, axis("x_dir")?, axis("y_dir")?);
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| a[k]*b[k]).sum::<f64>();
    if (dot(x,x)-1.0).abs() > 1e-8 || (dot(y,y)-1.0).abs() > 1e-8 || dot(x,y).abs() > 1e-8 { return None; }
    let mut result = Vec::new();
    for &p in &edge.controls {
        let d: [f64; 3] = std::array::from_fn(|k| p[k]-o[k]);
        let (u,v) = (dot(d,x), dot(d,y));
        let back: [f64; 3] = std::array::from_fn(|k| o[k]+u*x[k]+v*y[k]);
        if dist3(back,p) > MATCH_TOL_MM { return None; }
        result.push([u,v]);
    }
    Some(result)
}

/// Link both ends to the midpoints of distinct source spline edges in the imported solid.
pub(crate) fn link(out: &mut [Value], feats: &[Feature]) {
    for i in 0..out.len() {
        if out[i]["type"] != "sketch" || out[i]["sketch"].get("links").is_some() || out[i]["plane"]["type"] != "custom" { continue; }
        let Some(name) = out[i]["name"].as_str() else { continue };
        let Some(sk) = feats.iter().find(|f| f.kind == "sketch" && f.name == name).and_then(|f| f.sketch.as_ref()) else { continue };
        let pairs = candidates(sk);
        if pairs.is_empty() { continue; }
        // Earlier solid features can replace or divide the imported body. Do not guess their names.
        let Some(import) = out[..i].iter().rev().find(|g| !matches!(g["type"].as_str(), Some("sketch" | "construction_plane"))) else { continue };
        if import["type"] != "import" { continue; }
        let Some(body) = import["name"].as_str() else { continue };
        if !feats.iter().any(|f| f.kind == "import" && f.name == body && f.import_body.is_some()) { continue; }
        let Some(edges) = import["step"].as_str().and_then(spline_edges) else { continue };
        let middles: Vec<_> = edges.iter().map(SplineEdge::middle).collect();
        let points: Vec<_> = out[i]["sketch"]["points"].as_array().into_iter().flatten().collect();
        let mut links: Vec<(usize, [f64; 3], usize, Vec<[f64; 2]>)> = Vec::new();
        let mut linked = HashSet::new();
        for (a, b) in pairs {
            let mut pair = Vec::new();
            for pid in [a, b] {
                let id = format!("p{pid}");
                let Some((pi, p)) = points.iter().enumerate().find(|(_,p)| p["id"] == id && p["fixed"] == false && p.get("link").is_none()) else { break };
                let Some(at) = world(&out[i], p) else { break };
                let found: Vec<_> = middles.iter().enumerate().filter(|(_,m)| m.is_some_and(|m| dist3(m,at) < MATCH_TOL_MM)).map(|(n,_)| n).collect();
                if found.len() != 1 { break; }
                let Some(uvs) = project(&out[i], &edges[found[0]]) else { break };
                pair.push((pi, at, found[0], uvs));
            }
            if pair.len() != 2 || pair[0].2 == pair[1].2 { continue; }
            for (pi, at, edge, uvs) in pair {
                if linked.insert(pi) { links.push((pi, at, edge, uvs)); }
            }
        }
        if links.is_empty() { continue; }
        let body = body.to_string();
        let sketch = &mut out[i]["sketch"];
        let mut list = Vec::new();
        let mut counters: [u64; 3] = ["j","s","k"].map(|k| sketch["counters"][k].as_u64().unwrap_or(0));
        for (pi, at, edge, uvs) in links {
            counters[0] += 1; counters[1] += 1; counters[2] += 1;
            let link = format!("j{}", counters[0]);
            let curve = sketch["curves"].as_array().map_or(0, Vec::len);
            let mut ids = Vec::new();
            let pts = sketch["points"].as_array_mut().unwrap();
            for (n, uv) in uvs.into_iter().enumerate() {
                ids.push(pts.len());
                pts.push(json!({"id":format!("p_ref_{}_{}",counters[0],n),"pos":uv,"fixed":true,"link":link}));
            }
            sketch["curves"].as_array_mut().unwrap().push(json!({"id":format!("s{}",counters[1]),"type":"spline",
                "pts":ids,"control":true,"degree":edges[edge].degree,"nurbs":{"knots":edges[edge].knots},
                "construction":true,"link":link}));
            sketch["constraints"].as_array_mut().unwrap().push(json!({"id":format!("k{}",counters[2]),
                "type":"point_along","p":pi,"c":curve,"at":0.5}));
            list.push(json!({"id": link, "kind": "project", "source": {"type": "edge", "body": body, "at": at}}));
        }
        for (k, n) in ["j","s","k"].into_iter().zip(counters) { sketch["counters"][k] = json!(n); }
        sketch["links"] = json!(list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{Handle, Relation};

    fn sample() -> (Vec<Value>, Vec<Feature>) {
        let mut sk = Sketch::new("Sketch", 0);
        sk.points.extend([(1, (0.001, 0.0)), (2, (0.0, 0.002)), (3, (0.0, 0.0)),
            (4, (0.0, 0.001)), (5, (0.0, 0.0)), (6, (0.002, 0.0))]);
        sk.point_flags.extend([(1, 2), (2, 1)]);
        sk.raw_point_ids.extend([Some(1), Some(2)]);
        sk.record_circles.extend([Some((3, 4, true)), Some((5, 6, true))]);
        sk.record_lines.push(Some((1, 2, false, true)));
        sk.relations.push(Relation { kind: 12, groups: vec![vec![Handle { cls: "point".into(), id: 0 }],
            vec![Handle { cls: "point".into(), id: 1 }, Handle { cls: "arc".into(), id: 1 }]] });
        let mut imp = Feature::new("import", "Body", 0, "");
        imp.import_body = Some(vec![1]);
        let mut sketch = Feature::new("sketch", "Sketch", 1, "");
        sketch.sketch = Some(sk);
        let step = "#1=CARTESIAN_POINT('',(0.,0.,0.));\n#2=CARTESIAN_POINT('',(2.,0.,0.));\n#3=CARTESIAN_POINT('',(0.,1.,0.));\n#4=CARTESIAN_POINT('',(0.,3.,0.));\n#5=VERTEX_POINT('',#1);\n#6=VERTEX_POINT('',#2);\n#7=VERTEX_POINT('',#3);\n#8=VERTEX_POINT('',#4);\n#9=B_SPLINE_CURVE_WITH_KNOTS('',1,(#1,#2),.UNSPECIFIED.,.F.,.F.,(2,2),(0.,1.),.UNSPECIFIED.);\n#10=B_SPLINE_CURVE_WITH_KNOTS('',1,(#3,#4),.UNSPECIFIED.,.F.,.F.,(2,2),(0.,1.),.UNSPECIFIED.);\n#11=EDGE_CURVE('',#5,#6,#9,.T.);\n#12=EDGE_CURVE('',#7,#8,#10,.T.);\n#13=MANIFOLD_SOLID_BREP('',#14);";
        let out = vec![json!({"type":"import","name":"Body","step":step}), json!({"type":"sketch","name":"Sketch",
            "plane":{"type":"custom","plane":{"origin":[0,0,0],"x_dir":[1,0,0],"y_dir":[0,1,0]}},
            "sketch":{"points":[{"id":"p1","pos":[1,0],"fixed":false},{"id":"p2","pos":[0,2],"fixed":false}],
                "curves":[],"constraints":[],"counters":{}}})];
        (out, vec![imp, sketch])
    }

    #[test]
    fn references_follow_distinct_imported_edges() {
        let (mut out, feats) = sample();
        assert_eq!(source_imports(&feats), ["Body"]);
        link(&mut out, &feats);
        assert_eq!(out[1]["sketch"]["links"][0]["source"]["type"], "edge");
        assert_eq!(out[1]["sketch"]["links"][1]["source"]["at"], json!([0.0,2.0,0.0]));
        assert_eq!(out[1]["sketch"]["constraints"][0]["type"], "point_along");
        assert_eq!(out[1]["sketch"]["points"][0]["fixed"], false);
    }

    #[test]
    fn refuses_unproven_or_changed_references() {
        let (mut out, mut feats) = sample();
        out[0]["step"] = json!("#1=CARTESIAN_POINT('',(1.,0.,0.));\n#3=VERTEX_POINT('',#1);\n#5=MANIFOLD_SOLID_BREP('',#6);");
        link(&mut out, &feats);
        assert!(out[1]["sketch"].get("links").is_none());
        let (mut out, _) = sample();
        feats[1].sketch.as_mut().unwrap().lines.push((1, 2));
        link(&mut out, &feats);
        assert!(out[1]["sketch"].get("links").is_none());
        let (mut out, feats) = sample();
        out.insert(1, json!({"type":"extrude","name":"Other"}));
        link(&mut out, &feats);
        assert!(out[2]["sketch"].get("links").is_none());
    }
}
