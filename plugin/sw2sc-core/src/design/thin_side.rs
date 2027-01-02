//! Which side of its curves a thin extrude's wall stands, from the two points its thickness
//! (D5) measures between. SolidCraft's `inside` is to the left of a chain walked so that it
//! bends left, a straight one the way its first curve was drawn.

use serde_json::Value;

use crate::features::V3;

type P = [f64; 2];

fn sub(a: P, b: P) -> P { [a[0] - b[0], a[1] - b[1]] }
fn cross(a: P, b: P) -> f64 { a[0] * b[1] - a[1] * b[0] }
fn dist(a: P, b: P) -> f64 { sub(a, b)[0].hypot(sub(a, b)[1]) }

fn distance_to(p: P, a: P, b: P) -> f64 {
    let (d, w) = (sub(b, a), sub(p, a));
    let l = d[0] * d[0] + d[1] * d[1];
    let t = if l > 0.0 { ((w[0] * d[0] + w[1] * d[1]) / l).clamp(0.0, 1.0) } else { 0.0 };
    dist(p, [a[0] + t * d[0], a[1] + t * d[1]])
}

/// A curve as points along it, in its drawn direction. None for a kind not followed here.
fn along(c: &Value, points: &[P]) -> Option<Vec<P>> {
    let at = |k: &str| points.get(c[k].as_u64()? as usize).copied();
    match c["type"].as_str()? {
        "line" => Some(vec![at("a")?, at("b")?]),
        kind @ ("arc" | "circle") => {
            let o = at("c")?;
            let (r, from, mut turn) = if kind == "arc" {
                let (a, b) = (at("a")?, at("b")?);
                let from = (a[1] - o[1]).atan2(a[0] - o[0]);
                (dist(a, o), from, (b[1] - o[1]).atan2(b[0] - o[0]) - from)
            } else {
                (c["radius"].as_f64().or_else(|| c["r"].as_f64())?, 0.0, 0.0)
            };
            if turn <= 1e-9 {
                turn += std::f64::consts::TAU;
            }
            Some((0..=64).map(|i| { let t = from + turn * i as f64 / 64.0; [o[0] + r * t.cos(), o[1] + r * t.sin()] }).collect())
        }
        _ => None,
    }
}

/// `inside`, `outside` or `center`, for the wall of `curves` in this sketch whose thickness is
/// measured from `base` along `across` (model space, metres).
pub(super) fn side(sketch: &Value, curves: &[String], base: V3, across: V3, thickness_mm: f64) -> Option<&'static str> {
    let plane = &sketch["plane"]["plane"];
    let vec3 = |k: &str| -> Option<V3> { Some([plane[k][0].as_f64()?, plane[k][1].as_f64()?, plane[k][2].as_f64()?]) };
    let (o, x, y) = (vec3("origin")?, vec3("x_dir")?, vec3("y_dir")?);
    let flat = |p: V3| -> P {
        let d: V3 = std::array::from_fn(|k| p[k] * 1000.0 - o[k]);
        [(0..3).map(|k| d[k] * x[k]).sum(), (0..3).map(|k| d[k] * y[k]).sum()]
    };
    let (p, q) = (flat(base), flat(std::array::from_fn(|k| base[k] + across[k])));
    let points: Vec<P> = sketch["sketch"]["points"].as_array()?.iter()
        .map(|v| Some([v["pos"][0].as_f64()?, v["pos"][1].as_f64()?])).collect::<Option<_>>()?;
    let mut rest: Vec<Vec<P>> = sketch["sketch"]["curves"].as_array()?.iter()
        .filter(|c| c["id"].as_str().is_some_and(|id| curves.iter().any(|w| w == id)))
        .map(|c| along(c, &points)).collect::<Option<_>>()?;
    let near = |c: &[P]| c.windows(2).map(|s| distance_to(p, s[0], s[1])).fold(f64::INFINITY, f64::min);
    let first = (0..rest.len()).min_by(|a, b| near(&rest[*a]).total_cmp(&near(&rest[*b])))?;
    if near(&rest[first]) > thickness_mm / 4.0 {
        return Some("center");
    }
    // the chain through that curve, run the way it was drawn
    let mut chain = rest.remove(first);
    loop {
        let (head, tail) = (chain[0], *chain.last()?);
        if dist(head, tail) < 1e-6 && chain.len() > 2 {
            break;
        }
        let Some(i) = rest.iter().position(|c| [c[0], *c.last().unwrap_or(&c[0])].iter().any(|e| dist(*e, head) < 1e-6 || dist(*e, tail) < 1e-6)) else { break };
        let mut c = rest.remove(i);
        let (a, b) = (c[0], *c.last()?);
        if dist(a, tail) < 1e-6 {
            chain.extend(c.into_iter().skip(1));
        } else if dist(b, tail) < 1e-6 {
            c.reverse();
            chain.extend(c.into_iter().skip(1));
        } else {
            if dist(a, head) < 1e-6 {
                c.reverse();
            }
            c.extend(chain.into_iter().skip(1));
            chain = c;
        }
    }
    let area: f64 = (0..chain.len()).map(|i| cross(chain[i], chain[(i + 1) % chain.len()])).sum();
    if area < -1e-9 {
        chain.reverse();
    }
    let s = chain.windows(2).filter(|s| dist(s[0], s[1]) > 1e-9).min_by(|a, b| distance_to(p, a[0], a[1]).total_cmp(&distance_to(p, b[0], b[1])))?;
    let c = cross(sub(s[1], s[0]), sub(q, p));
    (c.abs() > 1e-9).then_some(if c > 0.0 { "inside" } else { "outside" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_thickness_dimension_says_which_side_of_an_l() {
        let sketch = json!({"plane": {"plane": {"origin": [0, 0, 0], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}},
            "sketch": {"points": [{"pos": [0, 20]}, {"pos": [0, 0]}, {"pos": [20, 0]}],
                "curves": [{"id": "l1", "type": "line", "a": 0, "b": 1}, {"id": "l2", "type": "line", "a": 1, "b": 2}]}});
        let curves = ["l1".to_string(), "l2".to_string()];
        let at = |across| side(&sketch, &curves, [0.01, 0.0, 0.0], across, 3.0);
        assert_eq!(at([0.0, 0.003, 0.0]), Some("inside"));
        assert_eq!(at([0.0, -0.003, 0.0]), Some("outside"));
    }
}
