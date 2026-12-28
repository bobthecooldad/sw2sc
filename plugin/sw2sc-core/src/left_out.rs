//! A round or chamfer SolidCraft can't build: the tree is kept with that feature suppressed, but
//! only where nothing else tells the rebuild from the part's own solid (port of
//! `sw2sc/left_out.py`).
//!
//! The two solids are cut from each other both ways. Every piece left over has to lie at the
//! feature's edges, and all of them together have to be no more than such a round can add or take,
//! so a hole, slot or boss that is missing or elsewhere still rejects the rebuild.

use serde_json::Value;

use crate::verify::SHAPE_REL;

/// What is left of one solid after another is cut from it: each piece's volume and box.
pub type Piece = (f64, [f64; 6]);

/// How much smaller (mm) a fillet is made that is exactly as wide as a round or bore beside its
/// edge. SolidCraft builds none at the very radius (the ball's centre stays put there) and none
/// 0.00001 mm smaller; at 0.0001 mm it builds from radius 0.2 to 400 mm (0.68.0 and 0.69.1).
pub const EASE_MM: f64 = 1e-4;

/// Whether SolidCraft refused a fillet only because it is as wide as a face beside its edge.
pub fn as_wide_as_a_face(errors: &[String]) -> bool {
    !errors.is_empty() && errors.iter().all(|m| m.contains("not supported yet") && m.contains("as wide as a face"))
}

/// Where the edge is that SolidCraft says a round takes the whole of.
pub fn whole_edge_at(message: &str) -> Option<[f64; 3]> {
    let (_, rest) = message.split_once("at the edge at (")?;
    let (point, rest) = rest.split_once(')')?;
    if !rest.starts_with(": its corners take the whole of the edge") {
        return None;
    }
    let v: Vec<f64> = point.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    <[f64; 3]>::try_from(v).ok()
}

/// Whether SolidCraft's error says it can't build a round, rather than that its edges are wrong.
pub fn refusal(message: &str) -> bool {
    message.contains("not supported yet") || message.starts_with("SMLib ")
}

fn at(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array().filter(|a| a.len() == 3)?;
    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt()
}

/// A box round an edge (`model.edges`: its start, middle, end and length): exact for a straight
/// one and for an open arc, a little wide for any other.
pub fn edge_box(edge: &Value) -> Option<[f64; 6]> {
    let (s, m, e, length) = (at(&edge["start"])?, at(&edge["mid"])?, at(&edge["end"])?, edge["length"].as_f64()?);
    let round = |c: [f64; 3], half: [f64; 3]| [c[0] - half[0], c[1] - half[1], c[2] - half[2], c[0] + half[0], c[1] + half[1], c[2] + half[2]];
    if (dist(s, e) - length).abs() <= 1e-6 * length.max(1.0) {
        return Some(std::array::from_fn(|k| if k < 3 { s[k].min(e[k]) } else { s[k - 3].max(e[k - 3]) }));
    }
    if dist(s, e) <= 1e-6 * length.max(1.0) {
        // closed: a circle has its middle across from its start; its plane isn't given
        let half = length / 2.0;
        let c: [f64; 3] = std::array::from_fn(|k| (s[k] + m[k]) / 2.0);
        let r = dist(s, m) / 2.0;
        return Some(if (2.0 * std::f64::consts::PI * r - length).abs() <= 1e-4 * length { round(c, [r; 3]) } else { round(s, [half; 3]) });
    }
    // the circle through the three points, where the edge is as long as its arc
    let (u, v): ([f64; 3], [f64; 3]) = (std::array::from_fn(|k| m[k] - s[k]), std::array::from_fn(|k| e[k] - s[k]));
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let n = cross(u, v);
    let nn = dot(n, n);
    if nn > 1e-18 {
        let (a, b) = (cross(v, n), cross(n, u));
        let c: [f64; 3] = std::array::from_fn(|k| s[k] + (dot(u, u) * a[k] + dot(v, v) * b[k]) / (2.0 * nn));
        let r = dist(c, s);
        let half = 2.0 * (dist(s, m) / (2.0 * r)).clamp(0.0, 1.0).asin();
        if (2.0 * half * r - length).abs() <= 1e-4 * length {
            return Some(round(c, std::array::from_fn(|k| r * (1.0 - n[k] * n[k] / nn).max(0.0).sqrt())));
        }
    }
    Some(round(m, [length / 2.0; 3]))
}

/// What one round or chamfer may tell two solids apart by: its edges (`model.edges`), its size and
/// how much a millimetre of edge can make at most (mm3).
pub struct Round {
    pub edges: Vec<Value>,
    pub size: f64,
    pub per_mm: f64,
}

impl Round {
    /// One left out whole: a fillet takes 0.21 of the square on its radius off a square corner, a
    /// chamfer half of it.
    pub fn whole(edges: Vec<Value>, size: f64) -> Self {
        Round { edges, size, per_mm: 0.55 * size * size }
    }

    /// One made `less` smaller than it is.
    pub fn smaller(edges: Vec<Value>, size: f64, less: f64) -> Self {
        Round { edges, size, per_mm: 0.55 * (size * size - (size - less).powi(2)) }
    }
}

/// The most these rounds can change a volume by (mm3), as `explains` allows; None where an edge has
/// no length.
pub fn most(rounds: &[Round]) -> Option<f64> {
    rounds.iter().flat_map(|r| r.edges.iter().map(move |e| Some(e["length"].as_f64()? * r.per_mm))).sum()
}

/// How much smaller an eased fillet is made to be compared: cutting two solids from each other that
/// are 0.0001 mm apart fails in SolidCraft.
pub fn compare_less(size: f64) -> f64 {
    (0.002 * size).max(0.01).min(0.5 * size)
}

/// Whether the pieces two solids leave of each other are what these rounds make, and nothing else.
/// `volume`: the part's own.
pub fn explains(pieces: &[Piece], rounds: &[Round], volume: f64) -> bool {
    if rounds.is_empty() || !volume.is_finite() || volume <= 0.0 {
        return false;
    }
    let mut runs: Vec<(Vec<[f64; 3]>, [f64; 6], f64)> = Vec::new();
    let mut most = 0.0;
    for round in rounds {
        if round.edges.is_empty() || !round.size.is_finite() || round.size <= 0.0 || !round.per_mm.is_finite() {
            return false;
        }
        // edges that meet make one round: the box round each such run
        let mut own: Vec<(Vec<[f64; 3]>, [f64; 6])> = Vec::new();
        for e in &round.edges {
            let (Some(b), Some(s), Some(m), Some(t), Some(l)) = (edge_box(e), at(&e["start"]), at(&e["mid"]), at(&e["end"]), e["length"].as_f64()) else { return false };
            most += l * round.per_mm;
            let mut run = (vec![s, m, t], b);
            let mut apart = Vec::new();
            for r in own {
                if r.0.iter().any(|p| [s, t].iter().any(|q| dist(*p, *q) < 1e-3)) {
                    run.0.extend(r.0);
                    run.1 = std::array::from_fn(|k| if k < 3 { run.1[k].min(r.1[k]) } else { run.1[k].max(r.1[k]) });
                } else {
                    apart.push(r);
                }
            }
            apart.push(run);
            own = apart;
        }
        // (a round reaches further than its radius from an edge sharper than square)
        runs.extend(own.into_iter().map(|(p, b)| (p, b, 2.0 * round.size)));
    }
    let tolerance = SHAPE_REL * volume.max(1.0);
    let (mut there, mut elsewhere) = (0.0, 0.0);
    for (v, b) in pieces {
        if !v.is_finite() || b.iter().any(|x| !x.is_finite()) {
            return false;
        }
        let fits = runs.iter().any(|(points, r, reach)| {
            (0..3).all(|k| b[k] >= r[k] - reach && b[k + 3] <= r[k + 3] + reach)
                && points.iter().any(|p| (0..3).all(|k| p[k] >= b[k] - reach && p[k] <= b[k + 3] + reach))
        });
        *(if fits { &mut there } else { &mut elsewhere }) += v.abs();
    }
    elsewhere <= tolerance && there <= most + tolerance
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line(a: [f64; 3], b: [f64; 3]) -> Value {
        json!({"start": a, "end": b, "mid": [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0, (a[2] + b[2]) / 2.0], "length": dist(a, b)})
    }

    #[test]
    fn boxes_round_edges() {
        let near = |a: [f64; 6], b: [f64; 6]| a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-6);
        assert!(near(edge_box(&line([0.0, 5.0, 2.0], [10.0, 0.0, 2.0])).unwrap(), [0.0, 0.0, 2.0, 10.0, 5.0, 2.0]));
        let half = json!({"start": [5.0, 0.0, 3.0], "mid": [0.0, 5.0, 3.0], "end": [-5.0, 0.0, 3.0], "length": 5.0 * std::f64::consts::PI});
        assert!(near(edge_box(&half).unwrap(), [-5.0, -5.0, 3.0, 5.0, 5.0, 3.0]));
        let whole = json!({"start": [5.0, 0.0, 3.0], "mid": [-5.0, 0.0, 3.0], "end": [5.0, 0.0, 3.0], "length": 10.0 * std::f64::consts::PI});
        assert!(near(edge_box(&whole).unwrap(), [-5.0, -5.0, -2.0, 5.0, 5.0, 8.0]));
    }

    #[test]
    fn only_the_round_itself_explains_a_difference() {
        // a round of 2 on a 40 mm edge of a 40 x 30 x 10 plate: 0.2146 * 4 * 40
        let edge = [line([0.0, 0.0, 10.0], [40.0, 0.0, 10.0])];
        let on = |edges: &[Value]| [Round::whole(edges.to_vec(), 2.0)];
        let round = (34.3, [0.0, 0.0, 8.0, 40.0, 2.0, 10.0]);
        assert!(explains(&[round], &on(&edge), 12000.0));
        assert!(explains(&[], &on(&edge), 12000.0));
        // a hole missing at the far side, a small one missing in the middle of the plate
        assert!(!explains(&[round, (60.0, [18.0, 18.0, 0.0, 22.0, 22.0, 10.0])], &on(&edge), 12000.0));
        assert!(!explains(&[round, (0.2, [19.0, 19.0, 9.0, 20.0, 20.0, 10.0])], &on(&edge), 12000.0));
        // more than such a round takes, at the same place
        assert!(!explains(&[(120.0, round.1)], &on(&edge), 12000.0));
        // a pocket on the plate's top inside a round that runs all the way along its rim
        let c = [[0.0, 0.0, 10.0], [40.0, 0.0, 10.0], [40.0, 30.0, 10.0], [0.0, 30.0, 10.0]];
        let rim: Vec<Value> = (0..4).map(|k| line(c[k], c[(k + 1) % 4])).collect();
        assert!(explains(&[(110.0, [0.0, 0.0, 8.0, 40.0, 30.0, 10.0])], &on(&rim), 12000.0));
        assert!(!explains(&[(110.0, [0.0, 0.0, 8.0, 40.0, 30.0, 10.0]), (4.0, [10.0, 10.0, 9.0, 14.0, 11.0, 10.0])], &on(&rim), 12000.0));
        // the same fillet 0.01 mm smaller: far less
        let less = [Round::smaller(edge.to_vec(), 2.0, compare_less(2.0))];
        assert!(explains(&[(0.34, round.1)], &less, 12000.0));
        assert!(!explains(&[(3.4, round.1)], &less, 12000.0));
        // nothing to go by
        assert!(!explains(&[round], &on(&[]), 12000.0));
        assert!(!explains(&[(f64::NAN, round.1)], &on(&edge), 12000.0));
    }

    #[test]
    fn the_most_a_round_can_change_a_volume_by() {
        let edges = vec![line([0.0, 0.0, 10.0], [40.0, 0.0, 10.0]), line([0.0, 30.0, 10.0], [40.0, 30.0, 10.0])];
        assert!((most(&[Round::whole(edges.clone(), 2.0)]).unwrap() - 0.55 * 4.0 * 80.0).abs() < 1e-9);
        assert!((most(&[Round::smaller(edges[..1].to_vec(), 2.0, 0.01)]).unwrap() - 0.55 * (4.0 - 1.99f64.powi(2)) * 40.0).abs() < 1e-9);
        assert_eq!(most(&[]), Some(0.0));
        assert_eq!(most(&[Round::whole(vec![json!({})], 2.0)]), None);
    }

    #[test]
    fn a_refusal_for_width_is_told_from_others() {
        let wide = "not supported yet: the fillet is larger than the faces beside its edges allow, at the edge at (1, 2, 3): the ball is as wide as a face it rolls on".to_string();
        let large = "not supported yet: the fillet is larger than the faces beside its edges allow".to_string();
        assert!(as_wide_as_a_face(std::slice::from_ref(&wide)));
        assert!(!as_wide_as_a_face(std::slice::from_ref(&large)));
        assert!(!as_wide_as_a_face(&[wide, large]));
        assert!(!as_wide_as_a_face(&[]));
        // that it can't build one is no word on another edge set that is no edge to round
        assert!(refusal("invalid input: not supported yet: the fillet meets a corner of this kind at (1, 2, 3)"));
        assert!(refusal("SMLib fillet: operation: the blend failed (status 1001)"));
        assert!(!refusal("invalid input: the edge at (1, 2, 3) is smooth: its faces meet tangentially"));
    }
}
