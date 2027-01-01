use super::*;

/// Rotates `v` by the occurrence transform's rotation, transposed (world to part).
pub(super) fn to_local(m: &Value, v: [f64; 3], point: bool) -> [f64; 3] {
    let c = |i: usize, k: usize| m[i][k].as_f64().unwrap_or(if i == k { 1.0 } else { 0.0 });
    let w = if point { [v[0] - c(3, 0), v[1] - c(3, 1), v[2] - c(3, 2)] } else { v };
    [0, 1, 2].map(|i| (0..3).map(|k| c(i, k) * w[k]).sum())
}

/// A point or direction of the part in the assembly's frame.
pub(super) fn to_world(m: &Value, v: [f64; 3], point: bool) -> [f64; 3] {
    let c = |i: usize, k: usize| m[i][k].as_f64().unwrap_or(if i == k { 1.0 } else { 0.0 });
    [0, 1, 2].map(|k| (0..3).map(|i| c(i, k) * v[i]).sum::<f64>() + if point { c(3, k) } else { 0.0 })
}

pub(super) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// A unit direction across `z`.
pub(super) fn across(z: [f64; 3]) -> [f64; 3] {
    let e = if z[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let x = cross(z, e);
    let n = dot(x, x).sqrt();
    x.map(|v| v / n)
}

pub(super) fn v3(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
}

pub(super) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
