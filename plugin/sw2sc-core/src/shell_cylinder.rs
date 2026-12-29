//! The inner offset of a cylindrical boss's two rounds vanishes when the
//! radius equals the shell thickness. Write the resulting cavity as a cut.

use serde_json::{json, Value};

use crate::design::param_name;
use crate::features::Feature;
use crate::pyfmt::repr;

type V = [f64; 3];

fn dot(a: V, b: V) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}
fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn vector(v: &Value) -> Option<V> {
    Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?])
}

struct Circle<'a> {
    sketch: &'a Value,
    origin: V,
    axis: V,
    radius: f64,
    curve: usize,
}

fn circle<'a>(g: &Value, out: &'a [Value]) -> Option<Circle<'a>> {
    let ext = &g["extent"];
    if g["type"] != "extrude"
        || g["suppressed"] == true
        || ext["convention"] != "total_distance"
        || ["start_offset", "taper", "taper2", "through_all"]
            .iter()
            .any(|k| ext.get(k).is_some())
    {
        return None;
    }
    let direction = ext["direction"].as_str()?;
    if direction != "positive" && direction != "negative" {
        return None;
    }
    let sk = out.iter().find(|s| s["id"] == g["sketch"])?;
    if sk["plane"]["type"] != "custom" {
        return None;
    }
    let plane = &sk["plane"]["plane"];
    let loops = g["profiles"]["loops"].as_array()?;
    if loops.len() != 1 || loops[0].as_array()?.len() != 1 {
        return None;
    }
    let id = &loops[0][0];
    let matches: Vec<_> = sk["sketch"]["curves"]
        .as_array()?
        .iter()
        .enumerate()
        .filter(|(_, c)| c["id"] == *id && c["type"] == "circle" && c["construction"] != true)
        .collect();
    if matches.len() != 1 {
        return None;
    }
    let (ci, c) = matches[0];
    let pos = &sk["sketch"]["points"][c["c"].as_u64()? as usize]["pos"];
    if pos[0].as_f64()?.hypot(pos[1].as_f64()?) > 1e-7 {
        return None;
    }
    let mut axis = cross(vector(&plane["x_dir"])?, vector(&plane["y_dir"])?);
    if (dot(axis, axis) - 1.0).abs() > 1e-7 {
        return None;
    }
    if direction == "negative" {
        axis = axis.map(|v| -v);
    }
    Some(Circle {
        sketch: sk,
        origin: vector(&plane["origin"])?,
        axis,
        radius: c["r"].as_f64()?,
        curve: ci,
    })
}

pub fn shell_cylinder(
    feats: &[Feature],
    out: &[Value],
    shell: &Feature,
    nid: i64,
) -> Option<(Value, Value, Vec<Value>)> {
    let t = shell.thin_mm.filter(|x| *x > 0.0)?;
    let face = shell.mirror_face?;
    if shell.kind != "shell" {
        return None;
    }
    let at = feats.iter().position(|f| f.name == shell.name)?;
    let ops: Vec<_> = feats[..at]
        .iter()
        .filter(|f| !["sketch", "plane", "absorbed"].contains(&f.kind.as_str()))
        .collect();
    if ops.len() != 3 || ops[0].kind != "boss" || ops[1].kind != "fillet" || ops[2].kind != "cut" {
        return None;
    }
    let (boss, fil, cut) = (ops[0], ops[1], ops[2]);
    let depth = boss.depth_mm?;
    if face.side
        || face.fid != cut.fid
        || face.v != 1
        || fil.full_round
        || !fil.variable_radii_mm.is_empty()
        || (fil.radius_mm? - t).abs() > 1e-7
        || fil.edges.len() != 2
        || depth <= 2.0 * t
        || (cut.depth_mm? - t).abs() > 1e-7
        || [boss, cut].iter().any(|f| {
            f.mid_plane
                || f.through_all
                || f.both_ways
                || f.start_from.is_some()
                || f.draft_deg_sides
                    .is_some_and(|v| v.iter().any(|a| a.is_some_and(|x| x != 0.0)))
        })
    {
        return None;
    }
    let mut ends = Vec::new();
    for (a, b) in &fil.edges {
        if a.fid != boss.fid || b.fid != boss.fid || a.side == b.side {
            return None;
        }
        ends.push(if a.side { b.v } else { a.v });
    }
    ends.sort_unstable();
    if ends != [0, 1] {
        return None;
    }
    let bg = out.iter().find(|g| g["name"] == boss.name)?;
    let fg = out.iter().find(|g| g["name"] == fil.name)?;
    let cg = out.iter().find(|g| g["name"] == cut.name)?;
    if bg["operation"] != "new_body"
        || cg["operation"] != "cut"
        || fg["suppressed"] == true
        || fg["type"] != "fillet"
        || fg["radius"] != param_name(&fil.name, "D1")
    {
        return None;
    }
    let b = circle(bg, out)?;
    let c = circle(cg, out)?;
    let delta = sub(c.origin, b.origin);
    let ad = sub(c.axis, b.axis);
    if b.radius <= 0.0
        || c.radius <= 0.0
        || c.radius >= b.radius - t - 1e-7
        || dot(delta, delta) >= 1e-12
        || dot(ad, ad) >= 1e-12
    {
        return None;
    }
    let points = fg["edges"].as_array()?;
    if points.len() != 2 {
        return None;
    }
    let mut distances = Vec::new();
    for p in points {
        let v = sub(vector(p)?, b.origin);
        let along = dot(v, b.axis);
        let radial = sub(v, b.axis.map(|x| along * x));
        if (dot(radial, radial).sqrt() - b.radius).abs() > 1e-5 {
            return None;
        }
        distances.push(along);
    }
    distances.sort_by(f64::total_cmp);
    if distances[0].abs() > 1e-5 || (distances[1] - depth).abs() > 1e-5 {
        return None;
    }
    let dims: Vec<_> = b.sketch["sketch"]["constraints"]
        .as_array()?
        .iter()
        .filter(|c| {
            c["c"].as_u64() == Some(b.curve as u64)
                && (c["type"] == "diameter" || c["type"] == "radius")
                && c["param"].as_str().is_some_and(|s| !s.is_empty())
                && c["driven"] != true
        })
        .collect();
    if dims.len() != 1 {
        return None;
    }
    let dim = dims[0];
    let thickness = param_name(&shell.name, "D1");
    let radius = param_name(&shell.name, "cavity_radius");
    let expr = format!(
        "{}{} - {}",
        dim["param"].as_str()?,
        if dim["type"] == "diameter" {
            " / 2"
        } else {
            ""
        },
        thickness
    );
    let direction = bg["extent"]["direction"].as_str()?;
    let offset = format!(
        "{}{}",
        if direction == "negative" { "-" } else { "" },
        thickness
    );
    let sketch = json!({"id": nid, "name": format!("{} cavity", shell.name), "type": "sketch",
        "suppressed": false, "plane": b.sketch["plane"],
        "sketch": {"points": [{"id": "origin", "pos": [0, 0], "fixed": true}],
                   "curves": [{"id": "c1", "type": "circle", "c": 0, "r": b.radius-t, "construction": false}],
                   "constraints": [{"id": "k1", "type": "radius", "c": 0, "param": radius, "value": b.radius-t}],
                   "counters": {"c": 1, "k": 1}}});
    let feature = json!({"id": nid+1, "name": shell.name, "type": "extrude", "suppressed": false,
        "sketch": nid, "operation": "cut", "profiles": {"type": "curves", "loops": [["c1"]]},
        "extent": {"convention": "total_distance", "direction": direction, "start_offset": offset,
                   "distance": format!("{} - 2 * {}", param_name(&boss.name, "D1"), thickness)}});
    let params = vec![
        json!({"name": thickness, "expr": repr(t), "model": true, "unit": "mm"}),
        json!({"name": radius, "expr": expr, "model": true, "unit": "mm"}),
    ];
    Some((sketch, feature, params))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::FaceRef;

    fn example() -> (Vec<Feature>, Vec<Value>) {
        let feature = |kind: &str, name: &str, fid| Feature {
            kind: kind.into(),
            name: name.into(),
            fid,
            ..Feature::default()
        };
        let mut boss = feature("boss", "Boss", 10);
        boss.depth_mm = Some(8.0);
        let mut fillet = feature("fillet", "Round", 20);
        fillet.radius_mm = Some(1.0);
        let side = FaceRef {
            side: true,
            fid: 10,
            v: 1,
        };
        let end = |v| FaceRef {
            side: false,
            fid: 10,
            v,
        };
        fillet.edges = vec![(side, end(0)), (end(1), side)];
        let mut cut = feature("cut", "Cut", 30);
        cut.depth_mm = Some(1.0);
        let mut shell = feature("shell", "Shell", 40);
        shell.thin_mm = Some(1.0);
        shell.mirror_face = Some(FaceRef {
            side: false,
            fid: 30,
            v: 1,
        });
        let sketch = |id, name: &str, radius| {
            json!({
                "id": id, "name": name, "type": "sketch",
                "plane": {"type": "custom", "plane": {"origin": [0,0,0], "x_dir": [1,0,0], "y_dir": [0,1,0]}},
                "sketch": {"points": [{"pos": [0,0]}], "curves": [{"id": "c1", "type": "circle", "c": 0, "r": radius}],
                           "constraints": [{"type": "diameter", "c": 0, "param": format!("{name}_D1")}]}
            })
        };
        let extrude = |id, name: &str, sk, op: &str| {
            json!({
                "id": id, "name": name, "type": "extrude", "sketch": sk, "operation": op,
                "profiles": {"type": "curves", "loops": [["c1"]]},
                "extent": {"convention": "total_distance", "direction": "positive", "distance": format!("{name}_D1")}
            })
        };
        let out = vec![
            sketch(1, "Profile", 10),
            extrude(2, "Boss", 1, "new_body"),
            json!({"id": 3, "name": "Round", "type": "fillet", "radius": "Round_D1", "edges": [[10,0,0],[10,0,8]]}),
            sketch(4, "Opening", 4),
            extrude(5, "Cut", 4, "cut"),
        ];
        (vec![boss, fillet, cut, shell], out)
    }

    #[test]
    fn linked_cavity_and_rejected_sequences() {
        let (feats, out) = example();
        let (sketch, cut, params) = shell_cylinder(&feats, &out, &feats[3], 6).unwrap();
        assert_eq!(sketch["sketch"]["curves"][0]["r"], 9.0);
        assert_eq!(cut["extent"]["start_offset"], "Shell_D1");
        assert_eq!(cut["extent"]["distance"], "Boss_D1 - 2 * Shell_D1");
        assert_eq!(params[1]["expr"], "Profile_D1 / 2 - Shell_D1");
        for change in 0..6 {
            let (mut feats, mut out) = example();
            match change {
                0 => feats[1].radius_mm = Some(2.0),
                1 => feats[2].depth_mm = Some(2.0),
                2 => feats[3].mirror_face.as_mut().unwrap().fid = 10,
                3 => out[3]["plane"]["plane"]["origin"][0] = json!(1),
                4 => out[2]["edges"][1][2] = json!(7),
                _ => out[0]["sketch"]["constraints"] = json!([]),
            }
            assert!(shell_cylinder(&feats, &out, &feats[3], 6).is_none());
        }
    }
}
