//! Full-length internal threads whose source profile extends past a blind bore.
//! The extended bore and joined core preserve the source's groove below the floor.

use serde_json::{json, Value};

use crate::features::{Feature, V3};

pub struct Profile {
    pub x: V3,
    pub inward: V3,
    pub origin: V3,
    pub pitch: f64,
    width: f64,
    depth: f64,
}

fn dot(a: V3, b: V3) -> f64 {
    (0..3).map(|k| a[k] * b[k]).sum()
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn vector(v: &Value) -> Option<V3> {
    Some([
        v.get(0)?.as_f64()?,
        v.get(1)?.as_f64()?,
        v.get(2)?.as_f64()?,
    ])
}

/// Recognize the four edges of the basic 60 degree source profile.
pub fn profile(feats: &[Feature], thread: &Feature) -> Option<Profile> {
    if thread.kind != "thread" || thread.thread.contains_key("length") {
        return None;
    }
    let pitch = thread.thread.get("pitch")?.as_f64()?;
    if !(pitch > 0.0) {
        return None;
    }
    let i = feats.iter().position(|f| f.name == thread.name)?;
    if feats.get(i + 1)?.kind != "plane" || feats.get(i + 2)?.kind != "sketch" {
        return None;
    }
    let sk = feats[i + 2].sketch.as_ref()?;
    if !sk.arcs.is_empty()
        || !sk.circles.is_empty()
        || !sk.splines.is_empty()
        || !sk.ellipses.is_empty()
        || !sk.conics.is_empty()
    {
        return None;
    }
    // A rotated profile on an offset plane can have a preliminary placement
    // followed by the plane reference's own placement. Use the latter when
    // the reader recovered it, just as for an ordinary rotated sketch.
    let (frame, origin) = sk.planes.iter()
        .find(|(_, how)| how == "rotation in its plane reference")
        .or_else(|| sk.planes.first())?.0;
    let depth = 5.0 * 3.0_f64.sqrt() * pitch / 16.0;
    let width = 0.75 * pitch;
    let corners = [
        (0.0, 0.0),
        (0.0, width),
        (depth, 5.0 * pitch / 16.0),
        (depth, 7.0 * pitch / 16.0),
    ];
    let tol = 1e-6_f64.max(pitch * 1e-6);
    let corner = |id: &u32| {
        let (x, y) = *sk.points.get(id)?;
        corners
            .iter()
            .position(|(a, b)| (x * 1000.0 - a).hypot(y * 1000.0 - b) <= tol)
    };
    let mut edges = Vec::new();
    for (i, (a, b)) in sk
        .lines
        .iter()
        .enumerate()
        .filter(|(i, _)| !sk.construction.contains(i))
    {
        let _ = i;
        let (a, b) = (corner(a)?, corner(b)?);
        edges.push((a.min(b), a.max(b)));
    }
    edges.sort_unstable();
    if edges != [(0, 1), (0, 2), (1, 3), (2, 3)] {
        return None;
    }
    Some(Profile {
        x: frame[0],
        inward: frame[1],
        origin: origin.map(|v| v * 1000.0),
        pitch,
        width,
        depth,
    })
}

impl Profile {
    /// Whether this is the profile of a thread cut outward from a bore of the
    /// thread's own diameter, given a cylinder's radius, axis and a point on that axis.
    pub fn cuts_bore(&self, diameter: f64, radius: f64, axis: V3, centre: V3) -> bool {
        let tol = 1e-5_f64.max(self.pitch * 1e-5);
        if (2.0 * radius - diameter).abs() > tol {
            return false;
        }
        let from = [0, 1, 2].map(|k| self.origin[k] - centre[k]);
        let along = dot(from, axis) / dot(axis, axis);
        let radial = [0, 1, 2].map(|k| from[k] - along * axis[k]);
        (dot(radial, radial).sqrt() - radius).abs() <= tol && dot(radial, self.x) >= radius * (1.0 - 1e-7)
    }

    /// SolidCraft's fields for the source's own thread form. Its major diameter
    /// is the profile's tip, which leaves a bore of the thread's diameter in place.
    pub fn write(&self, thread: &mut Value, diameter: f64, hand: &str) {
        thread["designation"] = json!(format!("Custom {:.6}x{:.6}x60", diameter + 2.0 * self.depth, self.pitch));
        thread["series"] = json!("custom");
        thread["hand"] = json!(hand);
        thread["start_on_face"] = json!(true);
        thread["offset"] = json!(format!("{:.12}", self.width / 2.0));
        thread["face_as_drawn"] = json!(true);
    }

    /// SolidCraft starts a thread's groove on the y axis of the frame its bore was
    /// built on. Turn a bore drawn by concentric circles, which the turn leaves
    /// where they were, so that the groove starts where the source's profile is.
    fn turn_bore(&self, out: &mut [Value], diameter: f64) {
        let radius = diameter / 2.0;
        let tol = 1e-5_f64.max(self.pitch * 1e-5);
        let centre = [0, 1, 2].map(|k| self.origin[k] - radius * self.x[k]);
        for sketch in out.iter_mut().filter(|g| g["type"] == "sketch" && g["plane"]["type"] == "custom") {
            let plane = &sketch["plane"]["plane"];
            let (Some(x), Some(y), Some(o)) = (vector(&plane["x_dir"]), vector(&plane["y_dir"]), vector(&plane["origin"])) else {
                continue;
            };
            let normal = cross(x, y);
            let from = [0, 1, 2].map(|k| o[k] - centre[k]);
            let along = dot(from, self.inward);
            let concentric = |p: &Value| {
                p["pos"].as_array().is_some_and(|p| p.iter().all(|v| v.as_f64().is_some_and(|v| v.abs() <= 1e-7)))
            };
            if dot(normal, self.inward).abs() < 1.0 - 1e-7
                || (dot(from, from) - along * along).abs().sqrt() > tol
                || !sketch["sketch"]["points"].as_array().is_some_and(|ps| ps.iter().all(concentric))
                || !sketch["sketch"]["curves"].as_array().is_some_and(|cs| {
                    cs.iter().all(|c| c["type"] == "circle")
                        && cs.iter().any(|c| c["construction"] != true && c["r"].as_f64().is_some_and(|r| (r - radius).abs() <= tol))
                })
            {
                continue;
            }
            sketch["plane"]["plane"]["y_dir"] = json!(self.x);
            sketch["plane"]["plane"]["x_dir"] = json!(cross(self.x, normal));
            return;
        }
    }
}

/// The thread's following plane and sketch describe the thread itself. Keep
/// them available when evaluating a prefix that stops at the thread.
pub(crate) fn prefix_end(feats: &[Feature], end: usize) -> usize {
    if end > 0 && end <= feats.len() && profile(feats, &feats[end - 1]).is_some() {
        end + 2
    } else {
        end
    }
}

/// Apply a selected candidate after the normal parameter expressions have been written.
pub fn apply(feats: &[Feature], out: &mut Vec<Value>, mut nid: i64) -> i64 {
    for thread in feats.iter().filter(|f| f.kind == "thread") {
        let Some(ti) = out
            .iter()
            .position(|g| g["name"] == thread.name && g["type"] == "thread")
        else {
            continue;
        };
        if out[ti].as_object_mut().and_then(|m| m.remove("_source_profile_bore")).is_some() {
            if let (Some(form), Some(diameter)) = (profile(feats, thread), thread.thread.get("diameter").and_then(Value::as_f64)) {
                form.turn_bore(&mut out[..ti], diameter);
            }
        }
        let hand = out[ti]
            .as_object_mut()
            .and_then(|m| m.remove("_source_profile_hand"));
        let Some(hand) = hand
            .as_ref()
            .and_then(Value::as_str)
            .filter(|h| matches!(*h, "right" | "left"))
        else {
            continue;
        };
        let Some(form) = profile(feats, thread) else {
            continue;
        };
        let Some(ci) = out[..ti]
            .iter()
            .rposition(|g| !matches!(g["type"].as_str(), Some("sketch" | "construction_plane")))
        else {
            continue;
        };
        let cut = &out[ci];
        if cut["type"] != "extrude" || cut["operation"] != "cut" {
            continue;
        }
        let Some(ext) = cut["extent"].as_object() else {
            continue;
        };
        if ext.len() != 3 || !ext.contains_key("convention") {
            continue;
        }
        let Some(direction) = ext
            .get("direction")
            .and_then(Value::as_str)
            .filter(|d| matches!(*d, "positive" | "negative"))
        else {
            continue;
        };
        let Some(original) = ext
            .get("distance")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        let Some(source_cut) = feats
            .iter()
            .find(|f| f.name == cut["name"].as_str().unwrap_or("") && f.kind == "cut")
        else {
            continue;
        };
        let Some(cut_depth) = source_cut.depth_mm.filter(|v| *v > 0.0) else {
            continue;
        };
        if source_cut.mid_plane
            || source_cut.both_ways
            || source_cut.through_all
            || source_cut.thin_mm.is_some()
            || source_cut
                .draft_deg_sides
                .is_some_and(|ds| ds.into_iter().flatten().any(|v| v != 0.0))
        {
            continue;
        }
        let Some(si) = out[..ti]
            .iter()
            .position(|g| g["id"] == cut["sketch"] && g["type"] == "sketch")
        else {
            continue;
        };
        let sketch = &out[si];
        if sketch["plane"]["type"] != "custom" {
            continue;
        }
        let plane = &sketch["plane"]["plane"];
        let (Some(px), Some(py), Some(po)) = (
            vector(&plane["x_dir"]),
            vector(&plane["y_dir"]),
            vector(&plane["origin"]),
        ) else {
            continue;
        };
        let Some(curves) = sketch["sketch"]["curves"].as_array() else {
            continue;
        };
        if curves.len() != 1 || curves[0]["type"] != "circle" || curves[0]["construction"] == true {
            continue;
        }
        let circle = &curves[0];
        let Some(cidx) = circle["c"].as_u64().map(|v| v as usize) else {
            continue;
        };
        let Some(pos) = sketch["sketch"]["points"]
            .get(cidx)
            .and_then(|p| p["pos"].as_array())
        else {
            continue;
        };
        if pos.len() != 2
            || pos[0]
                .as_f64()
                .unwrap_or(f64::INFINITY)
                .hypot(pos[1].as_f64().unwrap_or(f64::INFINITY))
                > 1e-7
        {
            continue;
        }
        let Some(radius) = circle["r"].as_f64().filter(|v| *v > 0.0) else {
            continue;
        };
        let Some(cid) = circle["id"].as_str() else {
            continue;
        };
        if cut["profiles"] != json!({"type":"curves", "loops":[[cid]]}) {
            continue;
        }
        let normal = cross(px, py);
        let sign = if direction == "positive" { 1.0 } else { -1.0 };
        let inward = normal.map(|v| v * sign);
        let radial = [0, 1, 2].map(|k| form.origin[k] - po[k]);
        let tol = 1e-5_f64.max(form.pitch * 1e-5);
        if (2.0 * radius
            - thread
                .thread
                .get("diameter")
                .and_then(Value::as_f64)
                .unwrap_or(0.0))
        .abs()
            > tol
        {
            continue;
        }
        if (dot(radial, radial).sqrt() - radius).abs() > tol || dot(radial, inward).abs() > tol {
            continue;
        }
        let radial = radial.map(|v| v / radius);
        if dot(radial, form.x) < 1.0 - 1e-7 || dot(inward, form.inward) < 1.0 - 1e-7 {
            continue;
        }
        let x = cross(radial, normal);
        let mut plane = plane.clone();
        plane["x_dir"] = json!(x);
        plane["y_dir"] = json!(cross(normal, x));
        let core_sketch = json!({"id":nid, "name":format!("{} Core Sketch",thread.name), "type":"sketch", "suppressed":false,
            "plane":{"type":"offset", "base":{"type":"custom", "plane":plane},
                     "distance":format!("{}({original})", if sign < 0.0 { "-" } else { "" })}, "sketch":sketch["sketch"]});
        let extension = form.width + 0.1 * form.pitch / 3.0_f64.sqrt();
        let core = json!({"id":nid+1, "name":format!("{} Core",thread.name), "type":"extrude", "suppressed":false,
            "sketch":nid, "operation":"join", "profiles":{"type":"curves", "loops":[[cid]]},
            "extent":{"convention":"total_distance", "direction":direction, "distance":format!("{:.12}",extension+form.pitch/8.0)}});
        out[si]["plane"]["plane"] = plane;
        out[ci]["extent"]["distance"] = json!(format!("({original}) + {extension:.12}"));
        let major = 2.0 * (radius + form.depth);
        let g = &mut out[ti];
        g["face"] = json!([0, 1, 2].map(|k| form.origin[k] + inward[k] * cut_depth / 2.0));
        g["from"] = json!([0, 1, 2].map(|k| form.origin[k] + inward[k] * 0.001));
        g["designation"] = json!(format!("Custom {major:.6}x{:.6}x60", form.pitch));
        g["series"] = json!("custom");
        g["hand"] = json!(hand);
        g["start_on_face"] = json!(true);
        g["offset"] = json!(format!("{:.12}", form.width / 2.0));
        g["extent"] = json!("length");
        g["length"] = json!(original);
        g["face_as_drawn"] = json!(true);
        out.splice(ti + 1..ti + 1, [core_sketch, core]);
        nid += 2;
    }
    nid
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::Sketch;

    fn example() -> (Vec<Feature>, Vec<Value>) {
        let p = 0.8;
        let d = 5.0 * 3.0_f64.sqrt() * p / 16.0;
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([
            (0, (0.0, 0.0)),
            (1, (0.0, 0.75 * p / 1000.0)),
            (2, (d / 1000.0, 5.0 * p / 16000.0)),
            (3, (d / 1000.0, 7.0 * p / 16000.0)),
        ]);
        sk.lines = vec![(0, 1), (0, 2), (1, 3), (2, 3)];
        sk.planes.push((
            (
                [[-1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, -1.0, 0.0]],
                [-0.0025, 0.0, 0.015],
            ),
            String::new(),
        ));
        let mut cut = Feature::new("cut", "Cut", 0, "");
        cut.depth_mm = Some(8.0);
        let mut thread = Feature::new("thread", "Thread", 0, "");
        thread.thread.insert("diameter".into(), json!(5.0));
        thread.thread.insert("pitch".into(), json!(p));
        let mut prof = Feature::new("sketch", "Profile", 0, "");
        prof.sketch = Some(sk);
        let feats = vec![cut, thread, Feature::new("plane", "Plane", 0, ""), prof];
        let out = vec![
            json!({"id":1,"name":"Bore","type":"sketch", "plane":{"type":"custom","plane":{"origin":[0,0,15],"x_dir":[1,0,0],"y_dir":[0,1,0]}},
                "sketch":{"points":[{"pos":[0,0]}],"curves":[{"id":"c1","type":"circle","c":0,"r":2.5}]}}),
            json!({"id":2,"name":"Cut","type":"extrude","sketch":1,"operation":"cut","profiles":{"type":"curves","loops":[["c1"]]},
                "extent":{"convention":"total_distance","direction":"negative","distance":"Cut_D1"}}),
            json!({"id":3,"name":"Thread","type":"thread","_source_profile_hand":"right"}),
        ];
        (feats, out)
    }

    #[test]
    fn source_profile_extends_bore_and_restores_core() {
        let (feats, mut out) = example();
        assert_eq!(apply(&feats, &mut out, 4), 6);
        assert_eq!(out[0]["plane"]["plane"]["x_dir"], json!([0.0, 1.0, 0.0]));
        assert_eq!(out[1]["extent"]["distance"], "(Cut_D1) + 0.646188021535");
        assert_eq!(out[2]["designation"], "Custom 5.866025x0.800000x60");
        assert_eq!(out[2]["series"], "custom");
        assert_eq!(out[2]["length"], "Cut_D1");
        assert_eq!(out[3]["plane"]["distance"], "-(Cut_D1)");
        assert_eq!(out[4]["operation"], "join");
        assert!(out[2].get("_source_profile_hand").is_none());
    }

    #[test]
    fn rotated_offset_profile_uses_the_recovered_reference_plane() {
        let (mut feats, mut out) = example();
        let sketch = feats[3].sketch.as_mut().unwrap();
        let actual = sketch.planes[0].0;
        sketch.planes[0] = ((actual.0, [0.0, 0.015, 0.0]), "rotation in its plane reference (on the offset plane)".into());
        sketch.planes.push((actual, "rotation in its plane reference".into()));
        assert_eq!(profile(&feats, &feats[1]).unwrap().origin, [-2.5, 0.0, 15.0]);
        assert_eq!(apply(&feats, &mut out, 4), 6);
    }

    #[test]
    fn a_thread_in_its_bore_turns_the_bore_to_its_start() {
        let (feats, mut out) = example();
        let form = profile(&feats, &feats[1]).unwrap();
        assert!(form.cuts_bore(5.0, 2.5, [0.0, 0.0, 1.0], [0.0, 0.0, 0.0]));
        // a shaft on the other side of the profile, and a wider hole
        assert!(!form.cuts_bore(5.0, 2.5, [0.0, 0.0, 1.0], [-5.0, 0.0, 0.0]));
        assert!(!form.cuts_bore(5.0, 2.6, [0.0, 0.0, 1.0], [0.0, 0.0, 0.0]));
        out[0]["plane"]["plane"] = json!({"origin":[0,0,15],"x_dir":[1,0,0],"y_dir":[0,-1,0]});
        out[2]["_source_profile_bore"] = json!(true);
        apply(&feats, &mut out, 4);
        assert_eq!(out[0]["plane"]["plane"]["y_dir"], json!([-1.0, 0.0, 0.0]));
        assert!(out[2].get("_source_profile_bore").is_none());
    }

    #[test]
    fn a_thread_prefix_keeps_its_source_profile_available() {
        let (feats, _) = example();
        assert_eq!(prefix_end(&feats, 1), 1);
        assert_eq!(prefix_end(&feats, 2), 4);
        assert_eq!(prefix_end(&feats, 3), 3);
    }

    #[test]
    fn rejects_unmatched_source_profiles_and_bores() {
        for change in 0..7 {
            let (mut feats, mut out) = example();
            match change {
                0 => {
                    feats[3]
                        .sketch
                        .as_mut()
                        .unwrap()
                        .points
                        .insert(2, (0.0003, 0.00025));
                }
                1 => out[0]["sketch"]["curves"][0]["r"] = json!(2.4),
                2 => out[0]["plane"]["plane"]["origin"][2] = json!(14),
                3 => feats[0].depth_mm = None,
                4 => feats[0].through_all = true,
                5 => feats[0].draft_deg_sides = Some([Some(1.0), None]),
                _ => {
                    feats[1].thread.insert("length".into(), json!(8));
                }
            }
            let mut before = out.clone();
            before[2]
                .as_object_mut()
                .unwrap()
                .remove("_source_profile_hand");
            assert_eq!(apply(&feats, &mut out, 4), 4);
            assert_eq!(out, before);
        }
    }
}
