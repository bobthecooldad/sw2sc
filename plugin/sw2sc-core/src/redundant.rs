//! Sketch dimensions the rest of their sketch already fixes. SolidWorks holds such a dimension as a
//! reference one: written as driving, changing it or the one it repeats makes SolidCraft refuse
//! the change as conflicting. Each is found by rank, at the drawn positions: a dimension whose
//! change with the points and radii is a combination of the relations' and the earlier
//! dimensions' is written driven.

use serde_json::{json, Value};

type Row = Vec<f64>;

/// Mark the redundant dimensions of each sketch of `features` driven, the earlier-numbered ones
/// driving. A driven one that repeats a single driving dimension of its value takes that one's
/// parameter as its expression in `params`, so the table shows it following.
pub fn mark(features: &mut [Value], params: &mut [Value]) {
    for f in features.iter_mut().filter(|f| f["type"] == "sketch") {
        tie(&mut f["sketch"]);
        for (dim, driver) in driven(&f["sketch"]) {
            let c = &mut f["sketch"]["constraints"][dim];
            c["driven"] = json!(true);
            let Some(name) = c["param"].as_str().map(String::from) else { continue };
            // (one dimension can write several constraints: a driven one of them shares its
            // driver's parameter, which must not be made to follow itself)
            if let (Some(driver), Some(p)) = (driver.filter(|d| *d != name), params.iter_mut().find(|p| p["name"] == name.as_str())) {
                p["expr"] = json!(driver);
            }
        }
    }
}

/// Tie a line's end drawn at a circle's top, bottom or side, the line running along the circle
/// there, where the sketch says only that it touches (the line tangent to the circle, or the end on
/// it): the end stays on the circle, level with or above its centre, and a tangent line stays
/// level. Without it a slot's far end lets go of its circle when a dimension changes.
fn tie(sketch: &mut Value) {
    let (Some(points), Some(curves), Some(cons)) = (sketch["points"].as_array(), sketch["curves"].as_array(), sketch["constraints"].as_array()) else {
        return;
    };
    let at = |i: &Value| {
        let p = &points.get(i.as_u64()? as usize)?["pos"];
        Some([p[0].as_f64()?, p[1].as_f64()?])
    };
    let has = |list: &[Value], k: &Value| list.iter().any(|c| c["type"] == k["type"] && ["p", "q", "c", "l"].iter().all(|key| c[*key] == k[*key] || (k["q"].is_u64() && c["p"] == k["q"] && c["q"] == k["p"])));
    let mut new: Vec<Value> = Vec::new();
    for (l, line) in curves.iter().enumerate().filter(|c| c.1["type"] == "line" && c.1["construction"] != true) {
        for (c, circle) in curves.iter().enumerate().filter(|c| c.1["type"] == "circle") {
            for (end, other) in [("a", "b"), ("b", "a")] {
                let (Some(p), Some(q), Some(o), Some(r)) = (at(&line[end]), at(&line[other]), at(&circle["c"]), circle["r"].as_f64()) else { continue };
                let near = |x: f64| x.abs() < 1e-6;
                // (0: the end above or below the centre; 1: beside it)
                let Some(axis) = (0..2).find(|&x| near(p[x] - o[x]) && near((p[1 - x] - o[1 - x]).abs() - r) && near(p[1 - x] - q[1 - x]) && !near(p[x] - q[x])) else { continue };
                let tangent = cons.iter().any(|k| k["type"] == "tangent" && [(&k["a"], &k["b"]), (&k["b"], &k["a"])].iter().any(|(a, b)| a.as_u64() == Some(l as u64) && b.as_u64() == Some(c as u64)));
                let on = json!({"type": "point_on_curve", "p": line[end], "c": c});
                if !tangent && !has(cons, &on) {
                    continue;
                }
                let level = json!({"type": (["vertical_points", "horizontal_points"][axis]), "p": line[end], "q": circle["c"]});
                let flat = json!({"type": (["horizontal", "vertical"][axis]), "l": l});
                for k in [Some(on), Some(level), tangent.then_some(flat)].into_iter().flatten() {
                    if !has(cons, &k) && !has(&new, &k) {
                        new.push(k);
                    }
                }
            }
        }
    }
    let last = cons.iter().filter_map(|k| k["id"].as_str()?.strip_prefix('k')?.parse::<u64>().ok()).max().unwrap_or(0);
    let Some(cons) = sketch["constraints"].as_array_mut() else { return };
    for (n, mut k) in new.into_iter().enumerate() {
        k["id"] = json!(format!("k{}", last + 1 + n as u64));
        cons.push(k);
    }
}

struct Sketch<'a> {
    points: &'a [Value],
    curves: &'a [Value],
    /// Where each point's x lies among the variables (None: fixed), then each circle's radius.
    point_at: Vec<Option<usize>>,
    radius_at: Vec<Option<usize>>,
    vars: Vec<f64>,
}

impl Sketch<'_> {
    fn point(&self, v: &[f64], i: &Value) -> Option<[f64; 2]> {
        let i = usize::try_from(i.as_u64()?).ok()?;
        match self.point_at.get(i)? {
            Some(at) => Some([v[*at], v[*at + 1]]),
            None => Some([self.points[i]["pos"][0].as_f64()?, self.points[i]["pos"][1].as_f64()?]),
        }
    }

    fn curve(&self, i: &Value) -> Option<(usize, &Value)> {
        let i = usize::try_from(i.as_u64()?).ok()?;
        Some((i, self.curves.get(i)?))
    }

    /// A line's start and unit direction, and its length.
    fn line(&self, v: &[f64], i: &Value) -> Option<([f64; 2], [f64; 2], f64)> {
        let c = self.curve(i)?.1;
        if c["type"] != "line" {
            return None;
        }
        let (a, b) = (self.point(v, &c["a"])?, self.point(v, &c["b"])?);
        let l = (b[0] - a[0]).hypot(b[1] - a[1]);
        (l > 1e-9).then(|| (a, [(b[0] - a[0]) / l, (b[1] - a[1]) / l], l))
    }

    /// A circle's or arc's centre and radius.
    fn round(&self, v: &[f64], i: &Value) -> Option<([f64; 2], f64)> {
        let (i, c) = self.curve(i)?;
        match c["type"].as_str()? {
            "circle" => Some((self.point(v, &c["c"])?, v[(*self.radius_at.get(i)?)?])),
            "arc" => {
                let (a, o) = (self.point(v, &c["a"])?, self.point(v, &c["c"])?);
                Some((o, (a[0] - o[0]).hypot(a[1] - o[1])))
            }
            _ => None,
        }
    }

    /// The end a line and an arc share.
    fn touch(&self, v: &[f64], line: &Value, arc: &Value) -> Option<[f64; 2]> {
        let (l, a) = (self.curve(line)?.1, self.curve(arc)?.1);
        if a["type"] != "arc" {
            return None;
        }
        let end = [&l["a"], &l["b"]].into_iter().find(|&p| *p == a["a"] || *p == a["b"])?;
        self.point(v, end)
    }

    /// What constraint `k` holds at zero (but for its value), at the variables `v`; none for a
    /// kind not measured here, which then makes nothing redundant.
    fn residual(&self, v: &[f64], k: &Value) -> Option<Vec<f64>> {
        let p = |key: &str| self.point(v, &k[key]);
        let line = |key: &str| self.line(v, &k[key]);
        let round = |key: &str| self.round(v, &k[key]);
        let off = |q: [f64; 2], (a, u, _): ([f64; 2], [f64; 2], f64)| (q[1] - a[1]) * u[0] - (q[0] - a[0]) * u[1];
        let apart = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
        Some(match k["type"].as_str()? {
            "coincident" => { let (a, b) = (p("p")?, p("q")?); vec![a[0] - b[0], a[1] - b[1]] }
            "horizontal" => vec![line("l")?.1[1]],
            "vertical" => vec![line("l")?.1[0]],
            "horizontal_points" => vec![p("p")?[1] - p("q")?[1]],
            "vertical_points" => vec![p("p")?[0] - p("q")?[0]],
            "parallel" | "collinear" | "perpendicular" | "angle" => {
                let (a, b) = (line("a")?, line("b")?);
                let (cross, dot) = (a.1[0] * b.1[1] - a.1[1] * b.1[0], a.1[0] * b.1[0] + a.1[1] * b.1[1]);
                match k["type"].as_str()? {
                    "parallel" => vec![cross],
                    "collinear" => vec![cross, off(b.0, a)],
                    "perpendicular" => vec![dot],
                    _ => vec![cross.atan2(dot)],
                }
            }
            "equal" => match (line("a"), line("b")) {
                (Some(a), Some(b)) => vec![a.2 - b.2],
                _ => vec![round("a")?.1 - round("b")?.1],
            },
            "concentric" => { let (a, b) = (round("a")?.0, round("b")?.0); vec![a[0] - b[0], a[1] - b[1]] }
            "midpoint" => {
                let (q, (a, u, l)) = (p("p")?, line("l")?);
                vec![q[0] - a[0] - u[0] * l / 2.0, q[1] - a[1] - u[1] * l / 2.0]
            }
            "symmetric" => {
                let (a, b, l) = (p("p")?, p("q")?, line("l")?);
                let mid = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
                vec![off(mid, l), (b[0] - a[0]) * l.1[0] + (b[1] - a[1]) * l.1[1]]
            }
            "point_on_curve" => match line("c") {
                Some(l) => vec![off(p("p")?, l)],
                None => { let (o, r) = round("c")?; vec![apart(p("p")?, o) - r] }
            },
            // (where the line ends on the arc's own end, the radius to it is square to the line: the
            // distance from the centre to the line does not change to first order there, and would
            // hold nothing)
            "tangent" => match (line("a"), line("b")) {
                (Some(l), None) => { let (o, r) = round("b")?; vec![match self.touch(v, &k["a"], &k["b"]) { Some(q) => (q[0] - o[0]) * l.1[0] + (q[1] - o[1]) * l.1[1], None => off(o, l).abs() - r }] }
                (None, Some(l)) => { let (o, r) = round("a")?; vec![match self.touch(v, &k["b"], &k["a"]) { Some(q) => (q[0] - o[0]) * l.1[0] + (q[1] - o[1]) * l.1[1], None => off(o, l).abs() - r }] }
                _ => {
                    let ((a, r), (b, s)) = (round("a")?, round("b")?);
                    let d = apart(a, b);
                    vec![if (d - r - s).abs() < (d - (r - s).abs()).abs() { d - r - s } else { d - (r - s).abs() }]
                }
            },
            "distance" => vec![apart(p("p")?, p("q")?)],
            "distance_x" => vec![p("p")?[0] - p("q")?[0]],
            "distance_y" => vec![p("p")?[1] - p("q")?[1]],
            "point_line_distance" => vec![off(p("p")?, line("l")?)],
            "diameter" | "radius" => vec![round("c")?.1],
            _ => return None,
        })
    }

    /// The residual's rows of change with the variables.
    fn rows(&self, k: &Value) -> Vec<Row> {
        const H: f64 = 1e-6;
        let Some(n) = self.residual(&self.vars, k).map(|r| r.len()) else { return Vec::new() };
        let mut rows = vec![vec![0.0; self.vars.len()]; n];
        let mut v = self.vars.clone();
        for i in 0..self.vars.len() {
            v[i] = self.vars[i] + H;
            let up = self.residual(&v, k);
            v[i] = self.vars[i] - H;
            let down = self.residual(&v, k);
            v[i] = self.vars[i];
            let (Some(up), Some(down)) = (up, down) else { return Vec::new() };
            for (row, (a, b)) in rows.iter_mut().zip(up.iter().zip(&down)) {
                row[i] = (a - b) / (2.0 * H);
            }
        }
        rows
    }
}

/// Add `row` to the orthonormal `basis`; false where it was already a combination of it.
fn add(basis: &mut Vec<Row>, mut row: Row) -> bool {
    let norm = |r: &Row| r.iter().map(|x| x * x).sum::<f64>().sqrt();
    let size = norm(&row);
    if size < 1e-9 {
        return false;
    }
    for _ in 0..2 {
        for b in basis.iter() {
            let along: f64 = row.iter().zip(b).map(|(a, b)| a * b).sum();
            row.iter_mut().zip(b).for_each(|(a, b)| *a -= along * b);
        }
    }
    let left = norm(&row);
    if left < 1e-5 * size {
        return false;
    }
    row.iter_mut().for_each(|x| *x /= left);
    basis.push(row);
    true
}

/// The redundant dimensions of a sketch, by constraint index, each with the one driving parameter
/// it repeats where there is such a one.
fn driven(sketch: &Value) -> Vec<(usize, Option<String>)> {
    let (Some(points), Some(curves), Some(cons)) = (sketch["points"].as_array(), sketch["curves"].as_array(), sketch["constraints"].as_array()) else {
        return Vec::new();
    };
    let mut s = Sketch { points, curves, point_at: Vec::new(), radius_at: Vec::new(), vars: Vec::new() };
    for p in points {
        if p["fixed"] == true {
            s.point_at.push(None);
        } else {
            s.point_at.push(Some(s.vars.len()));
            s.vars.extend([p["pos"][0].as_f64().unwrap_or(0.0), p["pos"][1].as_f64().unwrap_or(0.0)]);
        }
    }
    for c in curves {
        s.radius_at.push((c["type"] == "circle").then_some(s.vars.len()));
        if c["type"] == "circle" {
            s.vars.push(c["r"].as_f64().unwrap_or(0.0));
        }
    }
    let mut geometry = Vec::new();
    // (an arc's ends lie as far from its centre as each other)
    for c in curves.iter().filter(|c| c["type"] == "arc") {
        let end = json!({"type": "point_on_curve", "p": c["b"], "c": curves.iter().position(|x| x == c)});
        s.rows(&end).into_iter().for_each(|r| { add(&mut geometry, r); });
    }
    for k in cons.iter().filter(|k| k.get("param").is_none() && k["driven"] != true) {
        s.rows(k).into_iter().for_each(|r| { add(&mut geometry, r); });
    }
    // (`Sketch3_D10` after `Sketch3_D9`)
    let number = |name: &str| name.rsplit_once("_D").and_then(|x| x.1.parse::<u64>().ok()).unwrap_or(u64::MAX);
    let mut dims: Vec<(usize, &str)> = cons.iter().enumerate().filter_map(|(i, k)| Some((i, k["param"].as_str()?))).collect();
    dims.sort_by_key(|d| number(d.1));
    let mut basis = geometry.clone();
    let mut driving: Vec<(usize, &str)> = Vec::new();
    let mut out = Vec::new();
    for (i, name) in dims {
        let Some(row) = s.rows(&cons[i]).pop() else { continue };
        if row.iter().all(|x| x.abs() < 1e-9) {
            continue;
        }
        if add(&mut basis, row.clone()) {
            driving.push((i, name));
            continue;
        }
        let same = |j: usize| cons[j]["type"] == cons[i]["type"] || ["diameter", "point_line_distance", "distance", "distance_x", "distance_y"].iter().filter(|t| cons[i]["type"] == **t || cons[j]["type"] == **t).count() == 2;
        let repeats = driving.iter().find(|&&(j, _)| {
            let value = |x: usize| cons[x]["value"].as_f64().map(f64::abs);
            let equal = value(i).zip(value(j)).is_some_and(|(a, b)| (a - b).abs() < 1e-9);
            let mut alone = geometry.clone();
            if let Some(r) = s.rows(&cons[j]).pop() {
                add(&mut alone, r);
            }
            equal && same(j) && !add(&mut alone, row.clone())
        });
        out.push((i, repeats.map(|d| d.1.to_string())));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slot's end: a circle with a level line from its top and one from its bottom, the circle's
    /// diameter and the lines' distance both dimensioned.
    fn slot() -> Value {
        let at = |x: f64, y: f64| json!({"pos": [x, y], "fixed": false});
        json!({
            "points": [at(0.0, 0.0), at(0.0, 5.0), at(20.0, 5.0), at(0.0, -5.0), at(20.0, -5.0)],
            "curves": [{"type": "circle", "c": 0, "r": 5.0}, {"type": "line", "a": 1, "b": 2}, {"type": "line", "a": 3, "b": 4}],
            "constraints": [
                {"type": "horizontal", "l": 1}, {"type": "horizontal", "l": 2},
                {"type": "point_on_curve", "p": 1, "c": 0}, {"type": "vertical_points", "p": 1, "q": 0},
                {"type": "point_on_curve", "p": 3, "c": 0}, {"type": "vertical_points", "p": 3, "q": 0},
                {"type": "point_line_distance", "p": 1, "l": 2, "param": "Sketch1_D2", "value": 10.0},
                {"type": "diameter", "c": 0, "param": "Sketch1_D1", "value": 10.0}]})
    }

    #[test]
    fn a_width_its_end_circle_already_fixes_is_driven_and_follows_it() {
        let mut features = [json!({"type": "sketch", "sketch": slot()})];
        let mut params = [json!({"name": "Sketch1_D1", "expr": "10"}), json!({"name": "Sketch1_D2", "expr": "10"})];
        mark(&mut features, &mut params);
        let cons = &features[0]["sketch"]["constraints"];
        assert_eq!(cons[6]["driven"], json!(true));
        assert!(cons[7].get("driven").is_none());
        assert_eq!(params[1]["expr"], json!("Sketch1_D1"));
        assert_eq!(params[0]["expr"], json!("10"));
    }

    #[test]
    fn a_tangent_line_ending_at_the_circles_top_is_tied_there() {
        let mut s = slot();
        s["constraints"] = json!([{"id": "k1", "type": "tangent", "a": 0, "b": 1}]);
        tie(&mut s);
        let kinds: Vec<&str> = s["constraints"].as_array().unwrap().iter().filter_map(|k| k["type"].as_str()).collect();
        assert_eq!(kinds, ["tangent", "point_on_curve", "vertical_points", "horizontal"]);
    }

    #[test]
    fn a_dimension_of_its_own_stays_driving() {
        let mut s = slot();
        // the lines no longer end at the circle's top and bottom
        s["constraints"].as_array_mut().unwrap().drain(2..6);
        assert!(driven(&s).is_empty());
    }
}
