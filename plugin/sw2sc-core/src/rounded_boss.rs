//! Editable radial sections for a circular boss whose terminal round reaches its base.
use serde_json::{json, Value};

use crate::features::Feature;
use super::param_name;

/// Source-backed circles and their driving radius or diameter dimensions.
fn section_plan(boss: &Feature, fillet: &Feature, ext: &Value, sketch: &Value) -> Option<Vec<(usize, String, bool)>> {
    let (h, r) = (boss.depth_mm?, fillet.radius_mm?);
    if boss.kind != "boss" || fillet.kind != "fillet" || boss.own_body || boss.both_ways || boss.through_all
        || boss.draft_deg_sides.is_some_and(|s| s.iter().any(Option::is_some)) || boss.thin_mm.is_some()
        || fillet.full_round || !fillet.variable_radii_mm.is_empty() || !h.is_finite() || !r.is_finite() || !(0.0 < h && h < r)
        || ext["type"] != "extrude" || ext["operation"] != "join" || sketch["plane"]["type"] != "custom" { return None; }
    let extent = ext["extent"].as_object()?;
    if !matches!(extent.get("direction")?.as_str()?, "positive" | "negative")
        || extent.keys().any(|k| !["convention", "direction", "distance"].contains(&k.as_str())) { return None; }
    let distance: f64 = extent.get("distance")?.as_str()?.parse().ok()?;
    if !distance.is_finite() || (distance - h).abs() > 1e-7 { return None; }
    let loops = ext["profiles"]["loops"].as_array()?;
    if !(1..=8).contains(&loops.len()) { return None; }
    let ids: Vec<&str> = loops.iter().map(|l| {
        let l = l.as_array()?;
        (l.len() == 1).then(|| l[0].as_str()).flatten()
    }).collect::<Option<_>>()?;
    if ids.iter().enumerate().any(|(i, id)| ids[..i].contains(id)) { return None; }
    let curves = sketch["sketch"]["curves"].as_array()?;
    let drawn: Vec<_> = curves.iter().filter(|c| c["construction"] != true).collect();
    if drawn.len() != ids.len() || drawn.iter().any(|c| c["type"] != "circle" || !ids.contains(&c["id"].as_str().unwrap_or(""))) { return None; }
    let mut ends = Vec::new();
    for &(a, b) in &fillet.edges {
        let (end, side) = if !a.side { (a, b) } else { (b, a) };
        if end.side || !side.side || end.fid != boss.fid || side.fid != boss.fid || end.v != 1 { return None; }
        ends.push(side.v as usize);
    }
    ends.sort_unstable();
    if ends != (1..=ids.len()).collect::<Vec<_>>() { return None; }
    let cs = sketch["sketch"]["constraints"].as_array()?;
    let mut plan = Vec::new();
    for id in ids {
        let at = curves.iter().position(|c| c["id"] == id)?;
        let mut group = std::collections::HashSet::from([at]);
        loop {
            let before = group.len();
            for c in cs.iter().filter(|c| c["type"] == "equal") {
                let (Some(a), Some(b)) = (c["a"].as_u64(), c["b"].as_u64()) else { continue };
                if group.contains(&(a as usize)) || group.contains(&(b as usize)) { group.extend([a as usize, b as usize]); }
            }
            if group.len() == before { break; }
        }
        let dims: Vec<_> = cs.iter().filter(|c| matches!(c["type"].as_str(), Some("radius" | "diameter")) && c["driven"] != true
            && c["param"].as_str().is_some() && c["c"].as_u64().is_some_and(|i| group.contains(&(i as usize)))).collect();
        let [dim] = dims.as_slice() else { return None };
        let diameter = dim["type"] == "diameter";
        let radius = curves[at]["r"].as_f64()?;
        let want = dim["value"].as_f64()? / if diameter { 2.0 } else { 1.0 };
        if !radius.is_finite() || (radius - want).abs() > 1e-6 || radius <= (r*r - (r-h).powi(2)).sqrt() { return None; }
        let center = &sketch["sketch"]["points"][curves[at]["c"].as_u64()? as usize]["pos"];
        let (u, v) = (center[0].as_f64()?, center[1].as_f64()?);
        for &(other, _, _) in &plan {
            let c: &Value = &curves[other];
            let p = &sketch["sketch"]["points"][c["c"].as_u64()? as usize]["pos"];
            if (u - p[0].as_f64()?).hypot(v - p[1].as_f64()?) <= radius + c["r"].as_f64()? + 1e-7 { return None; }
        }
        plan.push((at, dim["param"].as_str()?.to_string(), diameter));
    }
    Some(plan)
}

/// Replace only the selected final boss and round. Returns the next feature id on success.
pub(super) fn replace(out: &mut Vec<Value>, nid: i64, boss: &Feature, fillet: &Feature) -> Option<i64> {
    let ext = out.last()?;
    if ext["type"] != "extrude" || ext["name"] != boss.name.as_str() { return None; }
    let sketch = out.iter().find(|g| g["id"] == ext["sketch"] && g["type"] == "sketch")?;
    let plan = section_plan(boss, fillet, ext, sketch)?;
    let v3 = |key: &str| -> Option<[f64; 3]> {
        let v = sketch["plane"]["plane"][key].as_array()?;
        Some([v.first()?.as_f64()?, v.get(1)?.as_f64()?, v.get(2)?.as_f64()?])
    };
    let (origin, x, y) = (v3("origin")?, v3("x_dir")?, v3("y_dir")?);
    let mut normal = [x[1]*y[2]-x[2]*y[1], x[2]*y[0]-x[0]*y[2], x[0]*y[1]-x[1]*y[0]];
    if ext["extent"]["direction"] == "negative" { normal = normal.map(|v| -v); }
    let (h, f) = (boss.depth_mm?, fillet.radius_mm?);
    let mut additions = Vec::new();
    for (i, (at, dim, diameter)) in plan.iter().enumerate() {
        let circle = &sketch["sketch"]["curves"][*at];
        let center = &sketch["sketch"]["points"][circle["c"].as_u64()? as usize];
        let (u, v) = (center["pos"][0].as_f64()?, center["pos"][1].as_f64()?);
        let world: [f64; 3] = std::array::from_fn(|k| origin[k] + u*x[k] + v*y[k]);
        let r = circle["r"].as_f64()?;
        let major = r - (f*f - (f-h).powi(2)).sqrt();
        let coords = [[0.0,0.0], [0.0,0.0], [r,0.0], [major,h], [0.0,h], [major,h-f]];
        let points: Vec<_> = coords.iter().enumerate().map(|(j, p)| {
            let id = if j == 0 { "origin".into() } else { format!("p{j}") };
            let mut point = json!({"id":id, "pos":p, "fixed":j <= 1});
            if j == 1 { point["link"] = json!("j1"); }
            point
        }).collect();
        let curves = json!([{"id":"l1","type":"line","a":1,"b":2}, {"id":"a1","type":"arc","a":2,"b":3,"c":5},
            {"id":"l2","type":"line","a":3,"b":4}, {"id":"l3","type":"line","a":4,"b":1},
            {"id":"l4","type":"line","a":1,"b":4,"construction":true,"centerline":true}]);
        let radius = if *diameter { format!("{dim}_radius") } else { dim.clone() };
        let mut cons = json!([{"type":"horizontal_points","p":1,"q":2}, {"type":"vertical_points","p":1,"q":4},
            {"type":"horizontal","l":2}, {"type":"vertical_points","p":3,"q":5},
            {"type":"radius","c":1,"param":param_name(&fillet.name,"D1"),"value":f},
            {"type":"distance_x","p":1,"q":2,"param":radius,"value":r},
            {"type":"distance_y","p":1,"q":4,"param":param_name(&boss.name,"D1"),"value":h}]);
        for (j, c) in cons.as_array_mut()?.iter_mut().enumerate() { c["id"] = json!(format!("k{}", j+1)); }
        let point = json!({"type":"sketch_point","sketch":sketch["id"],"point":center["id"]});
        let base = json!({"type":"custom","plane":{"origin":world,"x_dir":x,"y_dir":normal}});
        let sid = nid - 1 + 2*i as i64;
        additions.push(json!({"id":sid,"name":format!("{} section {}", boss.name, i+1),"type":"sketch","suppressed":false,
            "plane":{"type":"through_point","base":base,"point":point},
            "sketch":{"points":points,"curves":curves,"constraints":cons,"links":[{"id":"j1","kind":"project","source":point}],
                      "counters":{"a":1,"l":4,"c":0,"k":7}}}));
        let name = if i+1 == plan.len() { fillet.name.clone() } else { format!("{} round {}", boss.name, i+1) };
        additions.push(json!({"id":sid+1,"name":name,"type":"revolve","sketch":sid,"suppressed":false,"operation":"join",
            "profiles":{"type":"curves","loops":[["l1","a1","l2","l3"]]},
            "axis":{"type":"sketch_line","curve":"l4"},"angle":"360","convention":"sketch_normal"}));
    }
    out.pop();
    out.extend(additions);
    Some(nid - 1 + 2*plan.len() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::FaceRef;

    #[test]
    fn source_dimensions_drive_a_terminal_round() {
        let mut boss = Feature::new("boss", "Boss", 0, "");
        boss.fid = 7;
        boss.depth_mm = Some(1.0);
        let mut fillet = Feature::new("fillet", "Round", 1, "");
        fillet.radius_mm = Some(1.75);
        fillet.edges = vec![(FaceRef { side: false, fid: 7, v: 1 }, FaceRef { side: true, fid: 7, v: 1 })];
        let sketch = json!({"id":1,"type":"sketch","plane":{"type":"custom","plane":{"origin":[0,0,0],"x_dir":[1,0,0],"y_dir":[0,1,0]}},
            "sketch":{"points":[{"id":"p1","pos":[2,3]}],"curves":[{"id":"c1","type":"circle","c":0,"r":1.6}],
                      "constraints":[{"type":"diameter","c":0,"param":"D","value":3.2}]}});
        let ext = json!({"id":2,"name":"Boss","type":"extrude","operation":"join","sketch":1,
            "extent":{"convention":"total_distance","direction":"positive","distance":"1"},
            "profiles":{"type":"curves","loops":[["c1"]]}});
        let mut out = vec![sketch.clone(), ext.clone()];
        assert_eq!(replace(&mut out, 3, &boss, &fillet), Some(4));
        assert_eq!(out[1]["plane"]["type"], "through_point");
        assert_eq!(out[1]["sketch"]["links"][0]["source"]["point"], "p1");
        let cs = out[1]["sketch"]["constraints"].as_array().unwrap();
        assert!(cs.iter().any(|c| c["param"] == "D_radius"));
        assert!(cs.iter().any(|c| c["param"] == "Boss_D1"));
        assert!(cs.iter().any(|c| c["param"] == "Round_D1"));
        assert_eq!(out[2]["axis"]["curve"], "l4");
        fillet.edges[0].0.v = 0;
        assert!(section_plan(&boss, &fillet, &ext, &sketch).is_none());
        fillet.edges[0].0.v = 1;
        fillet.radius_mm = Some(0.5);
        assert!(section_plan(&boss, &fillet, &ext, &sketch).is_none());
        fillet.radius_mm = Some(1.75);
        let mut different = ext.clone();
        different["extent"]["distance"] = json!("2");
        assert!(section_plan(&boss, &fillet, &different, &sketch).is_none());
    }
}
