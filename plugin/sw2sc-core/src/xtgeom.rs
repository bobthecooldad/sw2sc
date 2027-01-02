//! A parsed Parasolid partition as a neutral B-rep that STEP can carry (port of
//! `sw2sc/xtgeom.py`).
//!
//! Exact where STEP has the same geometry: planes, cylinders, cones, spheres, tori, B-spline
//! surfaces and curves, lines, circles, ellipses, offsets of analytic surfaces. Approximated with
//! fitted B-splines where it doesn't: intersection curves, SP-curves, rolling-ball blends,
//! offsets of free-form surfaces, swept and spun surfaces. Lengths stay in metres here.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::rc::Rc;

use crate::nurbs::{self, Curve, Surface};
use crate::parasolid::{Node, Partition, F};

pub const NULL_DOUBLE: f64 = -3.14158e13;

pub type V = [f64; 3];

pub fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn mul(a: V, s: f64) -> V {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn norm(a: V) -> f64 {
    dot(a, a).sqrt()
}
pub fn unit(a: V) -> V {
    let n = norm(a);
    if n > 1e-300 { mul(a, 1.0 / n) } else { [0.0; 3] }
}
pub fn dist(a: V, b: V) -> f64 {
    norm(sub(a, b))
}
fn v3(p: &[f64]) -> V {
    [p[0], p[1], p[2]]
}
fn is_null(x: f64) -> bool {
    (x - NULL_DOUBLE).abs() < 1e3
}

#[derive(Debug)]
pub struct GeomError(pub String);

impl From<nurbs::NurbsError> for GeomError {
    fn from(e: nurbs::NurbsError) -> Self {
        GeomError(e.0)
    }
}

fn gerr<T>(m: impl Into<String>) -> Result<T, GeomError> {
    Err(GeomError(m.into()))
}

/// Python's float division: dividing by zero is an error, not infinity.
fn div(a: f64, b: f64) -> Result<f64, GeomError> {
    if b == 0.0 { gerr("float division by zero") } else { Ok(a / b) }
}

// --- neutral B-rep ------------------------------------------------------------------------
static NEXT_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
/// How far a sample of an approximated intersection edge may lie off the curve (Parasolid
/// works in metres: 1e-8 is 0.00001 mm, what a STEP reader takes as on the surface).
const SNAP_TOL: f64 = 1e-8;
/// How near the curve its samples are put: one only just within [`SNAP_TOL`] at its samples is
/// past it between them.
const FIT_TOL: f64 = 1e-9;
/// A point moving this many times its distance from two surfaces: they touch there.
const TOUCHING: f64 = 200.0;

/// Surfaces whose closest point is computed exactly.
const ANALYTIC: [&str; 5] = ["PLANE", "CYLINDER", "CONE", "SPHERE", "TORUS"];

fn new_id() -> usize {
    NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Debug)]
pub struct Vertex {
    pub id: usize,
    pub point: V,
}

#[derive(Clone, Debug)]
pub enum CurveSpec {
    Line(V, V),
    Circle(V, V, V, f64),
    Ellipse(V, V, V, f64, f64),
    BSpline(Curve),
}

#[derive(Debug)]
pub struct Edge {
    pub id: usize,
    pub start: Option<Rc<Vertex>>,
    pub end: Option<Rc<Vertex>>,
    pub curve: CurveSpec,
    pub same_sense: bool,
    pub approx: bool,
    /// the Parasolid curve it was made from (for tracing)
    pub source: String,
}

#[derive(Clone, Debug)]
pub struct Loop {
    pub edges: Vec<(Rc<Edge>, bool)>,
    pub vertex: Option<Rc<Vertex>>,
}

#[derive(Clone, Debug)]
pub enum SurfSpec {
    Plane(V, V, V),
    Cylinder(V, V, V, f64),
    Cone(V, V, V, f64, f64),
    Sphere(V, V, V, f64),
    Torus(V, V, V, f64, f64),
    BSpline(Surface),
    Blend(i64),
    /// a curve swept along a direction (STEP's surface of linear extrusion)
    Extrusion(Box<CurveSpec>, V),
    /// a curve spun about an axis through a point (STEP's surface of revolution)
    Revolution(Box<CurveSpec>, V, V),
}

#[derive(Clone, Debug)]
pub struct Face {
    pub surface: SurfSpec,
    pub same_sense: bool,
    pub loops: Vec<Loop>,
    pub approx: bool,
    pub source: String,
    pub colour: Option<V>,
}

#[derive(Clone, Debug)]
pub struct Shell {
    pub faces: Vec<Face>,
    pub closed: bool,
}

#[derive(Clone, Debug)]
pub struct Body {
    pub kind: String,
    pub outer: Vec<Shell>,
    pub voids: Vec<Shell>,
    pub name: String,
    pub colour: Option<V>,
}

/// The node's SDL/TYSA colour as three RGB fractions, if it has a valid one.
pub fn colour(part: &Partition, node: &Node) -> Option<V> {
    let mut found = None;
    let (mut a, mut hops) = (node.p("attributes_groups"), 0);
    while a != 0 && hops < 64 {
        let Some(at) = part.get(a) else { break };
        if at.name != "ATTRIBUTE" {
            break;
        }
        hops += 1;
        let name = part
            .get(at.p("definition"))
            .and_then(|dn| part.get(dn.p("identifier")))
            .and_then(|idn| idn.get("string"))
            .map(|s| match s {
                F::List(v) => v.iter().map(F::ch).collect(),
                F::Char(c) => c.to_string(),
                _ => String::new(),
            })
            .unwrap_or_default();
        if name == "SDL/TYSA_COLOUR" || name == "SDL/TYSA_COLOUR_2" {
            let mut values = Vec::new();
            if let Some(F::List(fields)) = at.get("fields") {
                for ptr in fields {
                    if let Some(nv) = part.get(ptr.ptr()) {
                        if nv.name == "REAL_VALUES" {
                            if let Some(F::List(vs)) = nv.get("values") {
                                values.extend(vs.iter().map(F::real));
                            }
                        }
                    }
                }
            }
            if values.len() >= 3 && values[..3].iter().all(|v| v.is_finite()) {
                let rgb = [values[0].clamp(0.0, 1.0), values[1].clamp(0.0, 1.0), values[2].clamp(0.0, 1.0)];
                if name == "SDL/TYSA_COLOUR_2" {
                    return Some(rgb);
                }
                found = Some(rgb);
            }
        }
        a = at.p("next");
    }
    found
}

// --- NURBS from nodes -----------------------------------------------------------------------
fn reals(n: Option<&Node>, k: &str) -> Result<Vec<f64>, GeomError> {
    let n = n.ok_or(GeomError("missing NURBS data".into()))?;
    Ok(n.get(k).map_or(vec![], |f| f.list().iter().map(F::real).collect()))
}

fn ints(n: Option<&Node>, k: &str) -> Result<Vec<i64>, GeomError> {
    let n = n.ok_or(GeomError("missing NURBS data".into()))?;
    Ok(n.get(k).map_or(vec![], |f| f.list().iter().map(F::int).collect()))
}

fn bcurve(part: &Partition, node: &Node) -> Result<Curve, GeomError> {
    let Some(nc) = part.get(node.p("nurbs")) else { return gerr("B-curve without NURBS data") };
    let dim = nc.i("vertex_dim") as usize;
    let raw = reals(part.get(nc.p("bspline_vertices")), "vertices")?;
    let knots = reals(part.get(nc.p("knots")), "knots")?;
    let mults = ints(part.get(nc.p("knot_mult")), "mult")?;
    let rational = nc.get("rational").is_some_and(F::truthy);
    if dim < if rational { 3 } else { 2 } {
        return gerr("B-curve with too few coordinates");
    }
    let (mut pts, mut w) = (Vec::new(), Vec::new());
    for i in 0..nc.i("n_vertices").max(0) as usize {
        let v = raw.get(i * dim..(i + 1) * dim).ok_or(GeomError("short vertex list".into()))?;
        if rational {
            let ww = if v[dim - 1] != 0.0 { v[dim - 1] } else { 1.0 };
            w.push(ww);
            pts.push(v[..dim - 1].iter().map(|c| c / ww).collect());
        } else {
            pts.push(v.to_vec());
        }
    }
    let u = nurbs::expand_knots(&knots, &mults);
    Ok(Curve::new(nc.i("degree") as usize, u, pts, if rational { Some(w) } else { None })?)
}

fn bsurface(part: &Partition, node: &Node) -> Result<Surface, GeomError> {
    let Some(ns) = part.get(node.p("nurbs")) else { return gerr("B-surface without NURBS data") };
    let dim = ns.i("vertex_dim") as usize;
    let raw = reals(part.get(ns.p("bspline_vertices")), "vertices")?;
    let (nu, nv) = (ns.i("n_u_vertices").max(0) as usize, ns.i("n_v_vertices").max(0) as usize);
    let rational = ns.get("rational").is_some_and(F::truthy);
    let u = nurbs::expand_knots(&reals(part.get(ns.p("u_knots")), "knots")?, &ints(part.get(ns.p("u_knot_mult")), "mult")?);
    let v = nurbs::expand_knots(&reals(part.get(ns.p("v_knots")), "knots")?, &ints(part.get(ns.p("v_knot_mult")), "mult")?);
    if dim < if rational { 4 } else { 3 } {
        return gerr("B-surface with too few coordinates");
    }
    let (mut grid, mut wgrid) = (Vec::new(), Vec::new());
    // vertices are stored with v varying fastest
    for i in 0..nu {
        let (mut row, mut wrow) = (Vec::new(), Vec::new());
        for j in 0..nv {
            let k = (i * nv + j) * dim;
            let p = raw.get(k..k + dim).ok_or(GeomError("short vertex list".into()))?;
            if rational {
                let ww = if p[dim - 1] != 0.0 { p[dim - 1] } else { 1.0 };
                wrow.push(ww);
                row.push([p[0] / ww, p[1] / ww, p[2] / ww]);
            } else {
                row.push([p[0], p[1], p[2]]);
            }
        }
        grid.push(row);
        wgrid.push(wrow);
    }
    let mut s = Surface::new(ns.i("u_degree") as usize, ns.i("v_degree") as usize, u, v, grid, if rational { Some(wgrid) } else { None })?;
    // (an SP-curve on a periodic surface may run past its domain, round the period)
    s.periodic = [ns.get("u_periodic").is_some_and(F::truthy), ns.get("v_periodic").is_some_and(F::truthy)];
    // (a periodic surface's knots run past its domain; STEP readers take clamped ones)
    if let Ok(c) = s.clamped() {
        s = c;
    }
    Ok(s)
}

// --- evaluators (the Python's closures) ---------------------------------------------------
pub enum CurveFn {
    Line(V, V),
    Circle(V, V, V, f64),
    Ellipse(V, V, V, f64, f64),
    B(Curve),
    Sp(Rc<SurfFn>, Curve),
}

impl CurveFn {
    pub fn at(&self, s: f64) -> V {
        match self {
            CurveFn::Line(p, d) => add(*p, mul(*d, s)),
            CurveFn::Circle(c, x, y, r) => add(*c, add(mul(*x, r * s.cos()), mul(*y, r * s.sin()))),
            CurveFn::Ellipse(c, x, y, a, b) => add(*c, add(mul(*x, a * s.cos()), mul(*y, b * s.sin()))),
            CurveFn::B(c) => v3(&c.at(s)),
            CurveFn::Sp(sf, c2) => {
                let q = c2.at(s);
                sf.at(q[0], q[1])
            }
        }
    }
}

pub type Dom = Option<(f64, f64)>;

/// What an approximated edge must lie on: an intersection curve, or the surfaces of a
/// tolerant edge's two faces.
#[derive(Clone, Copy)]
enum On<'a> {
    Intersection(&'a Node),
    Surfaces(i64, i64),
}

pub enum SurfFn {
    Plane(V, V, V),
    Cylinder(V, V, V, V, f64),
    Cone(V, V, V, V, f64, f64),
    Sphere(V, V, V, V, f64),
    Torus(V, V, V, V, f64, f64),
    B(Surface),
    Offset(Rc<SurfFn>, f64),
    Spun(Rc<CurveFn>, V, V),
    Swept(Rc<CurveFn>, V),
}

impl SurfFn {
    pub fn at(&self, u: f64, v: f64) -> V {
        match self {
            SurfFn::Plane(p, x, y) => add(*p, add(mul(*x, u), mul(*y, v))),
            SurfFn::Cylinder(p, a, x, y, r) => add(add(*p, mul(*x, r * u.cos())), add(mul(*y, r * u.sin()), mul(*a, v))),
            SurfFn::Cone(p, a, x, y, r, tn) => add(add(*p, mul(*a, v)), mul(add(mul(*x, u.cos()), mul(*y, u.sin())), r + v * tn)),
            SurfFn::Sphere(c, a, x, y, r) => add(*c, add(mul(add(mul(*x, u.cos()), mul(*y, u.sin())), r * v.cos()), mul(*a, r * v.sin()))),
            SurfFn::Torus(c, a, x, y, ma, mi) => add(*c, add(mul(add(mul(*x, u.cos()), mul(*y, u.sin())), ma + mi * v.cos()), mul(*a, mi * v.sin()))),
            SurfFn::B(s) => s.at(u, v),
            SurfFn::Offset(base, d) => add(base.at(u, v), mul(fd_normal(base, u, v, 1e-6), *d)),
            SurfFn::Spun(prof, b, a) => {
                let q = sub(prof.at(v), *b);
                let along = mul(*a, dot(q, *a));
                let rad = sub(q, along);
                add(*b, add(along, add(mul(rad, u.cos()), mul(cross(*a, rad), u.sin()))))
            }
            SurfFn::Swept(sec, d) => add(sec.at(u), mul(*d, v)),
        }
    }
}

fn fd_normal(f: &SurfFn, u: f64, v: f64, h: f64) -> V {
    let p = f.at(u, v);
    unit(cross(sub(f.at(u + h, v), p), sub(f.at(u, v + h), p)))
}

pub type SDom = (Dom, Dom);

pub struct Converter<'a> {
    pub p: &'a Partition,
    pub warnings: Vec<String>,
    vertices: HashMap<i64, Rc<Vertex>>,
    edges: Vec<(i64, Rc<Edge>)>,
    edge_at: HashMap<i64, usize>,
    surf_eval: HashMap<i64, (Rc<SurfFn>, SDom)>,
    charts: HashMap<i64, Vec<V>>,
    /// start points for feet on a surface: (u, v, point) on a grid, the grid's steps in u and v,
    /// and the longest diagonal of its cells
    grids: HashMap<i64, (Vec<(f64, f64, V)>, f64, f64, f64)>,
    spines: HashMap<i64, Vec<V>>,
    /// A laminar edge (one face on it) and the one it coincides with, and whether it runs the
    /// other way: the solid then closes where its file left the two apart.
    merged: Option<HashMap<i64, (i64, bool)>>,
    /// Where each ring edge's vertex goes (see ring_targets).
    rings: Option<HashMap<i64, Vec<V>>>,
    /// Rings written as several edges (see ring_pieces).
    pieces: HashMap<i64, Vec<Rc<Edge>>>,
    depth: Cell<u32>,
    /// While points are moved onto an intersection: feet are looked for from more starts (see
    /// foot_uv).
    careful: bool,
    /// Whether tolerant edges are moved onto both analytic support surfaces.
    pub(crate) snap_tolerant_edges: bool,
}

fn sense_plus(n: &Node) -> bool {
    n.get("sense").map_or(true, |s| s.ch() != '-')
}

impl<'a> Converter<'a> {
    pub fn new(p: &'a Partition) -> Self {
        Converter {
            p,
            warnings: vec![],
            vertices: HashMap::new(),
            edges: vec![],
            edge_at: HashMap::new(),
            surf_eval: HashMap::new(),
            charts: HashMap::new(),
            grids: HashMap::new(),
            spines: HashMap::new(),
            depth: Cell::new(0),
            careful: false,
            snap_tolerant_edges: true,
            merged: None,
            rings: None,
            pieces: HashMap::new(),
        }
    }

    fn node(&self, idx: i64, what: &str) -> Result<&'a Node, GeomError> {
        self.p.get(idx).ok_or(GeomError(what.into()))
    }

    pub fn warn(&mut self, msg: String) {
        if !self.warnings.contains(&msg) && self.warnings.len() < 200 {
            self.warnings.push(msg);
        }
    }

    /// (point(u, v), domain) for a surface node; a domain side may be None (unbounded).
    pub fn surface_fn(&mut self, idx: i64) -> Result<(Rc<SurfFn>, SDom), GeomError> {
        if let Some(x) = self.surf_eval.get(&idx) {
            return Ok((x.0.clone(), x.1));
        }
        let n = self.node(idx, "missing surface")?;
        let tau = Some((0.0, 2.0 * PI));
        let (fnc, dom): (SurfFn, SDom) = match n.name.as_str() {
            "PLANE" => {
                let (p, nn, x) = (n.v("pvec"), n.v("normal"), n.v("x_axis"));
                (SurfFn::Plane(p, x, cross(nn, x)), (None, None))
            }
            "CYLINDER" => {
                let (p, a, x, r) = (n.v("pvec"), n.v("axis"), n.v("x_axis"), n.r("radius"));
                (SurfFn::Cylinder(p, a, x, cross(a, x), r), (tau, None))
            }
            "CONE" => {
                let (p, a, x, r) = (n.v("pvec"), n.v("axis"), n.v("x_axis"), n.r("radius"));
                let tn = div(n.r("sin_half_angle"), n.r("cos_half_angle"))?;
                (SurfFn::Cone(p, a, x, cross(a, x), r, tn), (tau, None))
            }
            "SPHERE" => {
                let (c, a, x, r) = (n.v("centre"), n.v("axis"), n.v("x_axis"), n.r("radius"));
                (SurfFn::Sphere(c, a, x, cross(a, x), r), (tau, Some((-PI / 2.0, PI / 2.0))))
            }
            "TORUS" => {
                let (c, a, x) = (n.v("centre"), n.v("axis"), n.v("x_axis"));
                (SurfFn::Torus(c, a, x, cross(a, x), n.r("major_radius"), n.r("minor_radius")), (tau, Some((-PI, PI))))
            }
            "B_SURFACE" => {
                let s = bsurface(self.p, n)?;
                let d = s.domain();
                (SurfFn::B(s), (Some(d.0), Some(d.1)))
            }
            "OFFSET_SURF" => {
                let (base, bdom) = self.surface_fn(n.p("surface"))?;
                let bnode = self.node(n.p("surface"), "missing surface")?;
                let sign = if bnode.get("sense").is_some_and(|s| s.ch() == '-') { -1.0 } else { 1.0 };
                (SurfFn::Offset(base, n.r("offset") * sign), bdom)
            }
            "SPUN_SURF" => {
                let (prof, pd) = self.curve_fn(n.p("profile"))?;
                let pd = Self::spun_half(n).or(pd);
                (SurfFn::Spun(Rc::new(prof), n.v("base"), unit(n.v("axis"))), (tau, pd))
            }
            "SWEPT_SURF" => {
                let (sec, sd) = self.curve_fn(n.p("section"))?;
                (SurfFn::Swept(Rc::new(sec), unit(n.v("sweep"))), (sd, None))
            }
            t => return gerr(format!("surface type {t} not supported")),
        };
        let fnc = Rc::new(fnc);
        self.surf_eval.insert(idx, (fnc.clone(), dom));
        Ok((fnc, dom))
    }

    pub fn curve_fn(&mut self, idx: i64) -> Result<(CurveFn, Dom), GeomError> {
        let n = self.node(idx, "missing curve")?;
        let tau = Some((0.0, 2.0 * PI));
        Ok(match n.name.as_str() {
            "LINE" => (CurveFn::Line(n.v("pvec"), n.v("direction")), None),
            "CIRCLE" => {
                let (c, nn, x) = (n.v("centre"), n.v("normal"), n.v("x_axis"));
                (CurveFn::Circle(c, x, cross(nn, x), n.r("radius")), tau)
            }
            "ELLIPSE" => {
                let (c, nn, x) = (n.v("centre"), n.v("normal"), n.v("x_axis"));
                (CurveFn::Ellipse(c, x, cross(nn, x), n.r("major_radius"), n.r("minor_radius")), tau)
            }
            "B_CURVE" => {
                let c = bcurve(self.p, n)?;
                if c.pts[0].len() != 3 {
                    return gerr("2D B-curve used as a 3D curve");
                }
                let d = c.domain();
                (CurveFn::B(c), Some(d))
            }
            "TRIMMED_CURVE" => return self.curve_fn(n.p("basis_curve")),
            "SP_CURVE" => {
                let (sfn, _) = self.surface_fn(n.p("surface"))?;
                let mut c2 = bcurve(self.p, self.node(n.p("b_curve"), "missing curve")?)?;
                // Parasolid runs a spun surface's u along the profile and v round the axis,
                // SurfFn::Spun the other way round (an offset of one too)
                let mut s = self.p.get(n.p("surface"));
                while let Some(o) = s.filter(|o| o.name == "OFFSET_SURF") {
                    s = self.p.get(o.p("surface"));
                }
                if s.is_some_and(|s| s.name == "SPUN_SURF") {
                    for q in c2.pts.iter_mut() {
                        q.swap(0, 1);
                    }
                }
                let d = c2.domain();
                (CurveFn::Sp(sfn, c2), Some(d))
            }
            "INTERSECTION" => {
                let pts = self.chart_points(n)?;
                if pts.len() <= 1 {
                    return gerr("empty intersection chart");
                }
                let c = interp(&pts)?;
                let d = c.domain();
                (CurveFn::B(c), Some(d))
            }
            t => return gerr(format!("curve type {t} not supported")),
        })
    }

    /// An intersection curve's chart, densified, every point put exactly on the curve.
    fn refined_chart(&mut self, idx: i64) -> Vec<V> {
        if let Some(c) = self.charts.get(&idx) {
            return c.clone();
        }
        let n = self.p.get(idx);
        let pts = n.map_or(Ok(vec![]), |n| self.chart_points(n)).unwrap_or_default();
        let out = self.refine(n, &pts).unwrap_or_else(|_| pts.clone());
        self.charts.insert(idx, out.clone());
        out
    }

    fn refine(&mut self, n: Option<&Node>, pts: &[V]) -> Result<Vec<V>, GeomError> {
        let n = n.ok_or(GeomError("no node".into()))?;
        if pts.len() < 2 {
            return Ok(pts.to_vec());
        }
        let double = |d: &[V]| -> Result<Vec<V>, GeomError> {
            let c = interp(d)?;
            let (lo, hi) = c.domain();
            let k = 2 * (d.len() - 1);
            Ok((0..=k).map(|i| v3(&c.at(lo + (hi - lo) * i as f64 / k as f64))).collect())
        };
        // a closed chart too: an edge on a few of its points would bulge between them
        let mut dense = pts.to_vec();
        while dense.len() < 33 {
            dense = double(&dense)?;
        }
        let (mut fixed, left) = self.onto_intersection(n, dense.clone())?;
        // (a point sent a good part of a step away, and far further than the others moved, went
        // to another sheet of a surface that winds round and comes close again)
        let step = dense.windows(2).map(|w| dist(w[0], w[1])).fold(0.0, f64::max);
        let mut moved: Vec<f64> = fixed.iter().zip(&dense).map(|(a, b)| dist(*a, *b)).collect();
        moved.sort_by(f64::total_cmp);
        let usual = moved[moved.len() / 2];
        for (f, q) in fixed.iter_mut().zip(&dense) {
            if dist(*f, *q) > (0.1 * step).max(20.0 * usual) {
                *f = *q;
            }
        }
        if left == 0 {
            return Ok(fixed);
        }
        // A chart of a few points far apart strays further between them than its samples lie
        // apart, too far to be taken onto the curve: put them on it at each doubling instead,
        // while they are still near.
        let mut stepwise = pts.to_vec();
        while stepwise.len() < 33 {
            let (on, left) = self.onto_intersection(n, double(&stepwise)?)?;
            if left > 0 {
                return Ok(fixed);
            }
            stepwise = on;
        }
        Ok(stepwise)
    }

    /// Each point put on an intersection curve, but one that would move further than the points
    /// lie apart (onto another branch) stays where it is; and how many stayed.
    fn onto_intersection(&mut self, n: &Node, pts: Vec<V>) -> Result<(Vec<V>, usize), GeomError> {
        let step = pts.windows(2).map(|w| dist(w[0], w[1])).fold(f64::NEG_INFINITY, f64::max);
        let s = n.get("surface").map(|f| f.list().to_vec()).unwrap_or_default();
        if s.len() < 2 {
            return gerr("intersection without two surfaces");
        }
        let (mut fixed, mut left) = (Vec::new(), 0);
        for q in pts {
            let was = std::mem::replace(&mut self.careful, true);
            let q2 = self.on_intersection(n, q);
            self.careful = was;
            let q2 = q2?;
            if dist(q, q2) <= step {
                fixed.push(q2);
            } else {
                left += 1;
                fixed.push(q);
            }
        }
        Ok((fixed, left))
    }

    /// The point of an intersection curve nearest q: on both its surfaces, or for a blend's
    /// boundary, the foot of the blend's cross-section on its support.
    fn on_intersection(&mut self, n: &Node, q: V) -> Result<V, GeomError> {
        let s = n.get("surface").map(|f| f.list().to_vec()).unwrap_or_default();
        if s.len() < 2 {
            return gerr("intersection without two surfaces");
        }
        let (s0, s1) = (s[0].ptr(), s[1].ptr());
        let (n0, n1) = (self.p.get(s0), self.p.get(s1));
        let bb = if n0.is_some_and(|x| x.name == "BLEND_BOUND") { n0 } else if n1.is_some_and(|x| x.name == "BLEND_BOUND") { n1 } else { None };
        if let Some(bb) = bb {
            let blend = self.node(bb.p("blend"), "no blend")?;
            let c = self.spine_point(blend.index, q)?;
            let mut cands = Vec::new();
            for si in blend.get("surface").map(|f| f.list().to_vec()).unwrap_or_default() {
                cands.push(self.foot(si.ptr(), c, 0)?.0);
            }
            return cands.into_iter().min_by(|a, b| dist(*a, q).total_cmp(&dist(*b, q))).ok_or(GeomError("no supports".into()));
        }
        self.meeting_point(q, s0, s1)
    }

    /// The point nearest q that lies on both surfaces. Where they all but touch along their
    /// meeting line (a fillet running out), the least error in either surface sends that point far
    /// along them: a q that would move hundreds of times its distance from them is as good a
    /// point of the line as can be told, and only goes onto the surfaces.
    fn meeting_point(&mut self, q: V, s0: i64, s1: i64) -> Result<V, GeomError> {
        let p = self.solve_two(q, s0, 0.0, s1, 0.0, 12)?;
        if dist(p, q) > SNAP_TOL {
            let (a, b) = (self.foot(s0, q, 0)?.0, self.foot(s1, q, 0)?.0);
            if dist(p, q) > TOUCHING * dist(a, q).max(dist(b, q)) {
                return Ok(mul(add(a, b), 0.5));
            }
        }
        Ok(p)
    }

    /// The point of `on` nearest q.
    fn on_curve(&mut self, on: On<'a>, q: V) -> Result<V, GeomError> {
        let was = std::mem::replace(&mut self.careful, true);
        let out = match on {
            On::Intersection(n) => self.on_intersection(n, q),
            On::Surfaces(s0, s1) => self.meeting_point(q, s0, s1),
        };
        self.careful = was;
        out
    }

    /// An edge fitted through sampled points can stray from its surfaces between them: an
    /// intersection fitted through its chart (by most of a millimetre on coarse charts), a
    /// tolerant edge taken from one face's SP-curve (by the edge's tolerance from the other
    /// face), and a reader then can't put the edge on its faces. Sample it, move each sample
    /// onto the curve, fit again, with more samples each round, until no sample moves more
    /// than FIT_TOL. A sample that would move further than a tenth of the edge (onto another
    /// branch) stays where it is.
    fn snap_to(&mut self, on: On<'a>, mut c: Curve, start: Option<V>, end: Option<V>, limit: Option<f64>) -> Curve {
        let mut k = 53; // (no divisor of a usual number of points: samples at the points alone show nothing)
        for _ in 0..4 {
            let (lo, hi) = c.domain();
            let pts: Vec<V> = (0..=k).map(|i| v3(&c.at(lo + (hi - lo) * i as f64 / k as f64))).collect();
            // how far a sample may move: a tenth of the edge (a sample further off is on another
            // branch of the curve, or the edge was never on it), and no more than the limit given
            let gap = (0.1 * pts.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>()).min(limit.unwrap_or(f64::INFINITY));
            let (mut q, mut moved) = (Vec::with_capacity(pts.len()), 0.0f64);
            for (i, p) in pts.iter().enumerate() {
                let p2 = match (i, start, end) {
                    (0, Some(s), _) => s,
                    (i, _, Some(e)) if i == k => e,
                    _ => {
                        self.on_curve(on, *p).ok().filter(|x| dist(*x, *p) <= gap).unwrap_or(*p)
                    }
                };
                moved = moved.max(dist(p2, *p));
                q.push(p2);
            }
            if moved <= FIT_TOL {
                break;
            }
            // (an interpolant that swings out between its points is not taken)
            let len = |p: &[V]| p.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>();
            // (nor samples that went to and fro: each landed somewhere on a surface, no longer
            // along one line)
            if len(&q) > 1.1 * len(&pts) + SNAP_TOL {
                break;
            }
            match interp(&q) {
                Ok(c2) => {
                    let (lo2, hi2) = c2.domain();
                    let fine: Vec<V> = (0..=4 * k).map(|i| v3(&c2.at(lo2 + (hi2 - lo2) * i as f64 / (4 * k) as f64))).collect();
                    if len(&fine) > 1.05 * len(&q) + SNAP_TOL {
                        break;
                    }
                    c = c2
                }
                Err(_) => break,
            }
            k = (k * 2).min(384);
        }
        if std::env::var_os("SW2SC_TRACE").is_some() {
            // how far the edge ends up from each surface it is on
            let s: Vec<i64> = match on {
                On::Intersection(n) => n.get("surface").map(|f| f.list().iter().map(|s| s.ptr()).collect()).unwrap_or_default(),
                On::Surfaces(a, b) => vec![a, b],
            };
            let (lo, hi) = c.domain();
            let mut off = [0.0f64; 2];
            for i in 0..=64 {
                let p = v3(&c.at(lo + (hi - lo) * i as f64 / 64.0));
                for (j, si) in s.iter().take(2).enumerate() {
                    if let Ok((f, _)) = self.foot(*si, p, 0) {
                        off[j] = off[j].max(dist(f, p));
                    }
                }
            }
            eprintln!("trace: edge on {s:?}: off {:.2e} / {:.2e}", off[0], off[1]);
        }
        c
    }

    fn chart_points(&self, n: &Node) -> Result<Vec<V>, GeomError> {
        let ch = self.p.get(n.p("chart")).ok_or(GeomError("intersection without chart".into()))?;
        Ok(ch.get("hvec").map_or(vec![], |f| f.list().iter().map(F::v3).collect()))
    }

    /// Closest point on a surface: (foot, natural unit normal at the foot).
    pub fn foot(&mut self, idx: i64, p: V, depth: u32) -> Result<(V, V), GeomError> {
        let n = match self.p.get(idx) {
            Some(n) if depth <= 6 => n,
            _ => return gerr("no surface to project onto"),
        };
        match n.name.as_str() {
            "PLANE" => {
                let nn = unit(n.v("normal"));
                Ok((sub(p, mul(nn, dot(sub(p, n.v("pvec")), nn))), nn))
            }
            "CYLINDER" => {
                let a = unit(n.v("axis"));
                let q = sub(p, n.v("pvec"));
                let h = dot(q, a);
                let r = unit(sub(q, mul(a, h)));
                Ok((add(n.v("pvec"), add(mul(a, h), mul(r, n.r("radius")))), r))
            }
            "CONE" => {
                let a = unit(n.v("axis"));
                let (ca, sa) = (n.r("cos_half_angle"), n.r("sin_half_angle"));
                let q = sub(p, n.v("pvec"));
                let h = dot(q, a);
                let radial = sub(q, mul(a, h));
                let rho = norm(radial);
                let r = unit(radial);
                let d = (rho - n.r("radius") - h * div(sa, ca)?) * ca;
                let (h2, rho2) = (h + d * sa, rho - d * ca);
                Ok((add(n.v("pvec"), add(mul(a, h2), mul(r, rho2))), unit(sub(mul(r, ca), mul(a, sa)))))
            }
            "SPHERE" => {
                let r = unit(sub(p, n.v("centre")));
                Ok((add(n.v("centre"), mul(r, n.r("radius"))), r))
            }
            "TORUS" => {
                let a = unit(n.v("axis"));
                let q = sub(p, n.v("centre"));
                let h = dot(q, a);
                let r = unit(sub(q, mul(a, h)));
                let c = add(n.v("centre"), mul(r, n.r("major_radius")));
                let nn = unit(sub(p, c));
                Ok((add(c, mul(nn, n.r("minor_radius"))), nn))
            }
            "OFFSET_SURF" => {
                let base = self.node(n.p("surface"), "missing surface")?;
                let sign = if base.get("sense").is_some_and(|s| s.ch() == '-') { -1.0 } else { 1.0 };
                let d = n.r("offset") * sign;
                let (fb, nb) = self.foot(n.p("surface"), p, depth + 1)?;
                Ok((add(fb, mul(nb, d)), nb))
            }
            "BLENDED_EDGE" => {
                let c = self.spine_point(idx, p)?;
                let nn = unit(sub(p, c));
                Ok((add(c, mul(nn, self.blend_radius(n))), nn))
            }
            "BLEND_BOUND" => {
                let blend = self.node(n.p("blend"), "no blend")?;
                let s = blend.get("surface").map(|f| f.list().to_vec()).unwrap_or_default();
                let k = 1 - n.i("boundary");
                let si = s.get(k as usize).ok_or(GeomError("blend bound".into()))?.ptr();
                self.foot(si, p, depth + 1)
            }
            "SWEPT_SURF" => self.foot_swept(idx, p),
            "B_SURFACE" | "SPUN_SURF" => self.foot_numeric(idx, p),
            t => gerr(format!("cannot project onto {t}")),
        }
    }

    /// The foot on a swept surface, unbounded along the sweep: the section's point nearest p
    /// seen along the sweep, and on that line the point level with p.
    fn foot_swept(&mut self, idx: i64, p: V) -> Result<(V, V), GeomError> {
        let (f, dom) = self.surface_fn(idx)?;
        let (SurfFn::Swept(sec, d), (Some((u0, u1)), _)) = (&*f, dom) else {
            return self.foot_numeric(idx, p);
        };
        let d = *d;
        let off = |u: f64| {
            let q = sub(p, sec.at(u));
            let q = sub(q, mul(d, dot(q, d)));
            dot(q, q)
        };
        let n = 256;
        let us: Vec<f64> = (0..=n).map(|i| u0 + (u1 - u0) * i as f64 / n as f64).collect();
        let k = (0..=n).min_by(|a, b| off(us[*a]).total_cmp(&off(us[*b]))).unwrap_or(0);
        let (mut a, mut b) = (us[k.saturating_sub(1)], us[(k + 1).min(n)]);
        // (golden section between the neighbours of the nearest sample)
        let g = 0.5 * (5f64.sqrt() - 1.0);
        let (mut c, mut e) = (b - g * (b - a), a + g * (b - a));
        let (mut fc, mut fe) = (off(c), off(e));
        while b - a > (u1 - u0) * 1e-15 {
            if fc < fe {
                (b, e, fe) = (e, c, fc);
                c = b - g * (b - a);
                fc = off(c);
            } else {
                (a, c, fc) = (c, e, fe);
                e = a + g * (b - a);
                fe = off(e);
            }
        }
        let u = 0.5 * (a + b);
        let s0 = sec.at(u);
        let foot = add(s0, mul(d, dot(sub(p, s0), d)));
        let h = (u1 - u0) * 1e-6;
        let (ua, ub) = ((u - h).max(u0), (u + h).min(u1));
        let su = mul(sub(sec.at(ub), sec.at(ua)), div(1.0, ub - ua)?);
        Ok((foot, unit(cross(su, d))))
    }

    fn foot_numeric(&mut self, idx: i64, p: V) -> Result<(V, V), GeomError> {
        self.foot_uv(idx, p).map(|(_, _, q, n)| (q, n))
    }

    /// The foot on a bounded surface, with its parameters (past the domain, where the surface
    /// is continued along its tangents, they lie outside it).
    fn foot_uv(&mut self, idx: i64, p: V) -> Result<(f64, f64, V, V), GeomError> {
        let careful = self.careful;
        let (f, dom) = self.surface_fn(idx)?;
        let ((u0, u1), (v0, v1)) = match dom {
            (Some(a), Some(b)) => (a, b),
            _ => return gerr("cannot project onto an unbounded swept surface"),
        };
        if !self.grids.contains_key(&idx) {
            // the start points: a B-surface with many spans (a sweep winding round several
            // times) needs more than 14 a side, or the nearest start lies on the wrong turn
            let (mu, mv) = match &*f {
                SurfFn::B(s) => ((2 * s.g.len()).clamp(14, 160), (2 * s.g[0].len()).clamp(14, 160)),
                _ => (14, 14),
            };
            let mut g = Vec::new();
            for i in 0..=mu {
                for j in 0..=mv {
                    let (u, v) = (u0 + (u1 - u0) * i as f64 / mu as f64, v0 + (v1 - v0) * j as f64 / mv as f64);
                    g.push((u, v, f.at(u, v)));
                }
            }
            let mut diag = 0.0f64;
            for i in 0..mu {
                for j in 0..mv {
                    let k = i * (mv + 1) + j;
                    diag = diag.max(dist(g[k].2, g[k + mv + 2].2)).max(dist(g[k + 1].2, g[k + mv + 1].2));
                }
            }
            self.grids.insert(idx, (g, (u1 - u0) / mu as f64, (v1 - v0) / mv as f64, diag));
        }
        let (g, gu, gv, diag) = &self.grids[&idx];
        let (gu, gv, diag) = (*gu, *gv, *diag);
        let d2 = |q: &V| (q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2) + (q[2] - p[2]).powi(2);
        let (hu, hv) = ((u1 - u0) * 1e-6, (v1 - v0) * 1e-6);
        // (a periodic surface has no border at its seam: it goes on round the period there)
        let round = match &*f {
            SurfFn::B(s) => s.periodic,
            _ => [false; 2],
        };
        let within = |u: f64, v: f64| (if round[0] { u } else { u.max(u0).min(u1) }, if round[1] { v } else { v.max(v0).min(v1) });
        let tangents = |u: f64, v: f64| -> Result<(V, V), GeomError> {
            let ((ua, va), (ub, vb)) = (within(u - hu, v - hv), within(u + hu, v + hv));
            Ok((mul(sub(f.at(ub, v), f.at(ua, v)), div(1.0, ub - ua)?), mul(sub(f.at(u, vb), f.at(u, va)), div(1.0, vb - va)?)))
        };
        let ext = |u: f64, v: f64| -> Result<(V, Option<(V, V)>), GeomError> {
            let (uc, vc) = within(u, v);
            let q = f.at(uc, vc);
            if uc == u && vc == v {
                return Ok((q, None));
            }
            let (su, sv) = tangents(uc, vc)?;
            Ok((add(q, add(mul(su, u - uc), mul(sv, v - vc))), Some((su, sv))))
        };
        let (lim_u, lim_v) = (2.0 * (u1 - u0), 2.0 * (v1 - v0));
        let newton = |mut u: f64, mut v: f64| -> Result<(f64, f64, V, V), GeomError> {
            for _ in 0..30 {
                let (q, t) = ext(u, v)?;
                let (su, sv) = match t {
                    Some(t) => t,
                    None => tangents(u, v)?,
                };
                let r = sub(p, q);
                let (a, b, c) = (dot(su, su), dot(su, sv), dot(sv, sv));
                let det = a * c - b * b;
                if det.abs() < 1e-300 {
                    break;
                }
                let du = (c * dot(r, su) - b * dot(r, sv)) / det;
                let dv = (a * dot(r, sv) - b * dot(r, su)) / det;
                u = (u + du).max(u0 - lim_u).min(u1 + lim_u);
                v = (v + dv).max(v0 - lim_v).min(v1 + lim_v);
                if du.abs() < (u1 - u0) * 1e-13 && dv.abs() < (v1 - v0) * 1e-13 {
                    break;
                }
            }
            let (q, t) = ext(u, v)?;
            let (su, sv) = match t {
                Some(t) => t,
                None => tangents(u, v)?,
            };
            Ok((u, v, q, unit(cross(su, sv))))
        };
        let best = g.iter().fold(None::<&(f64, f64, V)>, |b, x| match b {
            Some(bb) if d2(&bb.2) <= d2(&x.2) => Some(bb),
            _ => Some(x),
        });
        let (u, v, _) = *best.unwrap();
        let mut out = newton(u, v)?;
        // the nearest start can lie on another sheet of the surface where it comes close to
        // itself (the turns of a coil that touch), and the foot found from it is a nearest
        // point there only: a nearer foot elsewhere has a start within one cell of it, so while
        // points are moved onto an intersection (which would go over to the other sheet's) up
        // to three such starts away from those tried are tried too, for a point off the surface
        // by more than a thousandth of a cell and less than a cell (one further off is no point
        // of the intersection yet, and goes on from either foot)
        let d = dist(p, out.2);
        if careful && d > 1e-3 * diag && d < diag {
            let mut tried = vec![(u, v)];
            let mut cands: Vec<&(f64, f64, V)> = g.iter().filter(|x| d2(&x.2).sqrt() < d + diag).collect();
            cands.sort_by(|a, b| d2(&a.2).total_cmp(&d2(&b.2)));
            for c in cands {
                if tried.len() > 3 {
                    break;
                }
                if tried.iter().any(|t| (c.0 - t.0).abs() <= 2.5 * gu && (c.1 - t.1).abs() <= 2.5 * gv) {
                    continue;
                }
                tried.push((c.0, c.1));
                let o = newton(c.0, c.1)?;
                if dist(p, o.2) < dist(p, out.2) - 1e-12 {
                    out = o;
                }
            }
        }
        Ok(out)
    }

    fn blend_radius(&self, n: &Node) -> f64 {
        let r = n.get("range").and_then(|f| f.list().first().map(F::real)).unwrap_or(f64::NAN);
        if !is_null(r) { r.abs() } else { 0.0 }
    }

    fn range(&self, n: &Node, i: usize) -> f64 {
        n.get("range").and_then(|f| f.list().get(i).map(F::real)).unwrap_or(f64::NAN)
    }

    fn surfaces(n: &Node) -> Result<(i64, i64), GeomError> {
        let s = n.get("surface").map(|f| f.list().to_vec()).unwrap_or_default();
        if s.len() < 2 {
            return gerr("blend without two surfaces");
        }
        Ok((s[0].ptr(), s[1].ptr()))
    }

    /// Signed distances of the spine from the two supporting surfaces.
    fn blend_targets(&self, n: &Node) -> Result<(f64, f64), GeomError> {
        let (a, b) = Self::surfaces(n)?;
        let mut out = [0.0; 2];
        for (i, si) in [a, b].iter().enumerate() {
            let s = self.p.get(*si);
            let sign = if s.is_some_and(|s| s.get("sense").is_some_and(|x| x.ch() == '-')) { -1.0 } else { 1.0 };
            out[i] = if s.is_some_and(|s| s.name == "BLENDED_EDGE" && self.blend_radius(s) == 0.0) {
                self.range(n, i).abs() // distance from a cliff edge has no sign
            } else {
                self.range(n, i) * sign
            };
        }
        Ok((out[0], out[1]))
    }

    /// Move p (the least distance) so that its signed distance from s0 is d0 and from s1 is d1.
    fn solve_two(&mut self, mut p: V, s0: i64, d0: f64, s1: i64, d1: f64, iters: usize) -> Result<V, GeomError> {
        for _ in 0..iters {
            let (f0, n0) = self.foot(s0, p, 0)?;
            let (f1, n1) = self.foot(s1, p, 0)?;
            let e0 = d0 - dot(sub(p, f0), n0);
            let e1 = d1 - dot(sub(p, f1), n1);
            if e0.abs() < 1e-13 && e1.abs() < 1e-13 {
                break;
            }
            let g = dot(n0, n1);
            let det = 1.0 - g * g;
            if det < 1e-10 {
                p = add(p, mul(n0, e0));
                break;
            }
            let a = (e0 - g * e1) / det;
            let b = (e1 - g * e0) / det;
            p = add(p, add(mul(n0, a), mul(n1, b)));
        }
        Ok(p)
    }

    /// Dense points on a blend's spine, exactly at the blend's offsets from its supports.
    fn spine_polyline(&mut self, idx: i64) -> Result<Vec<V>, GeomError> {
        if let Some(s) = self.spines.get(&idx) {
            return Ok(s.clone());
        }
        let n = self.node(idx, "missing blend")?;
        let spine = self.p.get(n.p("spine")).ok_or(GeomError("blend without spine".into()))?;
        let mut pts = if spine.name == "INTERSECTION" {
            self.chart_points(spine)?
        } else {
            let (cfn, dom) = self.curve_fn(n.p("spine"))?;
            let (a, b) = dom.ok_or(GeomError("unbounded spine".into()))?;
            (0..49).map(|i| cfn.at(a + (b - a) * i as f64 / 48.0)).collect()
        };
        self.spines.insert(idx, pts.clone()); // guards against a blend that supports itself
        if self.blend_radius(n) == 0.0 {
            return Ok(pts);
        }
        let (s0, s1) = Self::surfaces(n)?;
        let (d0, d1) = self.blend_targets(n)?;
        // at least one point per radius along it: a long spine (a blend along a spiral) taken
        // at 49 points strays from the blend, and its centres are then found on the wrong turn
        let r = self.blend_radius(n);
        let len: f64 = pts.windows(2).map(|w| dist(w[0], w[1])).sum();
        let target = ((len / r).ceil() as usize + 1).clamp(49, 1025);
        let got = (|| -> Result<Vec<V>, GeomError> {
            while 2 <= pts.len() && pts.len() < target {
                let c = interp(&pts)?;
                let (lo, hi) = c.domain();
                let k = 2 * (pts.len() - 1);
                pts = (0..=k).map(|i| v3(&c.at(lo + (hi - lo) * i as f64 / k as f64))).collect();
            }
            let mut out = Vec::new();
            for q in &pts {
                out.push(self.solve_two(*q, s0, d0, s1, d1, 30)?);
            }
            Ok(out)
        })();
        let pts = got.unwrap_or_else(|_| self.spines[&idx].clone());
        self.spines.insert(idx, pts.clone());
        Ok(pts)
    }

    /// The spine point whose cross-section circle passes nearest p.
    fn spine_point(&mut self, idx: i64, p: V) -> Result<V, GeomError> {
        let n = self.node(idx, "missing blend")?;
        let mut sp = self.p.get(n.p("spine"));
        while let Some(s) = sp.filter(|s| s.name == "TRIMMED_CURVE") {
            sp = self.p.get(s.p("basis_curve"));
        }
        if let Some(s) = sp {
            if s.name == "LINE" {
                let d = unit(s.v("direction"));
                return Ok(add(s.v("pvec"), mul(d, dot(sub(p, s.v("pvec")), d))));
            }
            if s.name == "CIRCLE" {
                let nn = unit(s.v("normal"));
                let q = sub(p, s.v("centre"));
                let radial = sub(q, mul(nn, dot(q, nn)));
                if norm(radial) > 1e-12 {
                    return Ok(add(s.v("centre"), mul(unit(radial), s.r("radius"))));
                }
            }
        }
        let pts = self.spine_polyline(idx)?;
        if pts.len() < 2 {
            return gerr("blend spine with under two points");
        }
        let (s, _) = project_param(&pts, p);
        let mut q = at(&pts, s);
        if self.depth.get() < 3 && self.blend_radius(n) > 0.0 {
            self.depth.set(self.depth.get() + 1);
            let got = (|| -> Result<V, GeomError> {
                let (s0, s1) = Self::surfaces(n)?;
                let (d0, d1) = self.blend_targets(n)?;
                self.solve_two(q, s0, d0, s1, d1, 6)
            })();
            if let Ok(q2) = got {
                let span = if pts.len() > 1 { dist(pts[0], pts[1]) } else { 0.0 };
                if dist(q, q2) <= span.max(1e-9) {
                    q = q2;
                }
            }
            self.depth.set(self.depth.get() - 1);
        }
        Ok(q)
    }

    fn line_spine(sp: &Node, bpts: &[V]) -> Vec<V> {
        let d = unit(sp.v("direction"));
        let ts: Vec<f64> = bpts.iter().map(|q| dot(sub(*q, sp.v("pvec")), d)).collect();
        let lo = ts.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = ts.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let pad = 0.05 * (hi - lo) + 1e-6;
        (0..9).map(|i| add(sp.v("pvec"), mul(d, lo - pad + (hi - lo + 2.0 * pad) * i as f64 / 8.0))).collect()
    }

    /// (curve spec, same_sense, approx) for an edge running start -> end.
    fn edge_curve(&mut self, cidx: i64, start: Option<V>, end: Option<V>) -> Result<(CurveSpec, bool, bool), GeomError> {
        let n = self.node(cidx, "edge without curve")?;
        let sense = sense_plus(n);
        match n.name.as_str() {
            "TRIMMED_CURVE" => {
                let basis = self.node(n.p("basis_curve"), "missing curve")?;
                let bsense = sense_plus(basis);
                let (spec, ss, approx) = self.edge_curve(n.p("basis_curve"), start, end)?;
                if approx {
                    return Ok((spec, ss, approx));
                }
                return Ok((spec, sense == bsense, false));
            }
            "LINE" => return Ok((CurveSpec::Line(n.v("pvec"), unit(n.v("direction"))), sense, false)),
            "CIRCLE" => return Ok((CurveSpec::Circle(n.v("centre"), unit(n.v("normal")), unit(n.v("x_axis")), n.r("radius")), sense, false)),
            "ELLIPSE" => {
                return Ok((CurveSpec::Ellipse(n.v("centre"), unit(n.v("normal")), unit(n.v("x_axis")), n.r("major_radius"), n.r("minor_radius")), sense, false))
            }
            "B_CURVE" => {
                let c = bcurve(self.p, n)?;
                if c.pts[0].len() == 3 {
                    return Ok((CurveSpec::BSpline(c), sense, false));
                }
            }
            _ => {}
        }
        // approximate: a dense polyline in the curve's own direction, then cut to the edge
        let mut pts: Vec<V> = if n.name == "INTERSECTION" {
            self.refined_chart(cidx)
        } else {
            let (f, dom) = self.curve_fn(cidx)?;
            let (a, b) = dom.ok_or(GeomError(format!("unbounded {}", n.name)))?;
            samples_along(|s| f.at(s), a, b)
        };
        if !sense {
            pts.reverse();
        }
        let mut c = fit_between(&pts, start, end)?;
        if n.name == "INTERSECTION" {
            c = self.snap_to(On::Intersection(n), c, start, end, None);
        }
        Ok((CurveSpec::BSpline(c), true, true))
    }

    /// (spec, flip, approx): flip when the STEP surface's normal is the opposite of the
    /// Parasolid surface's natural normal (None for a blend, oriented later).
    fn face_surface(&mut self, idx: i64, loops: &[Loop]) -> Result<(SurfSpec, Option<bool>, bool), GeomError> {
        let n = self.node(idx, "face without surface")?;
        Ok(match n.name.as_str() {
            "PLANE" => (SurfSpec::Plane(n.v("pvec"), unit(n.v("normal")), unit(n.v("x_axis"))), Some(false), false),
            "CYLINDER" => (SurfSpec::Cylinder(n.v("pvec"), unit(n.v("axis")), unit(n.v("x_axis")), n.r("radius")), Some(false), false),
            "CONE" => {
                let semi = n.r("sin_half_angle").atan2(n.r("cos_half_angle"));
                (SurfSpec::Cone(n.v("pvec"), unit(n.v("axis")), unit(n.v("x_axis")), n.r("radius"), semi), Some(false), false)
            }
            "SPHERE" => (SurfSpec::Sphere(n.v("centre"), unit(n.v("axis")), unit(n.v("x_axis")), n.r("radius")), Some(false), false),
            "TORUS" => {
                if n.r("major_radius") <= n.r("minor_radius") {
                    // a spindle torus (its tube crosses the axis) or a horn torus (its tube
                    // touches it), which STEP's toroidal surface is not
                    let (c, a, big, r) = (n.v("centre"), unit(n.v("axis")), n.r("major_radius"), n.r("minor_radius"));
                    let x = n.v("x_axis");
                    let x = unit(sub(x, mul(a, dot(x, a))));
                    let (cn, oc) = (unit(cross(a, x)), add(c, mul(x, big)));
                    if big > 1e-9 && (r * r - big * big).max(0.0).sqrt() < 1e-8 && loops_round(loops, c, a, Some(oc)) < 2 {
                        // a horn torus, closed both ways however it is sampled, which SolidCraft
                        // fails to seam: its profile circle spun about the axis, facing the way
                        // the torus's natural normal does. (Not a spindle torus: an open body
                        // with one written so is not imported at all, and sampled over one side
                        // of the axis it gives other volumes)
                        let spun = SurfFn::Spun(Rc::new(CurveFn::Circle(oc, x, cross(cn, x), r)), c, a);
                        let (u, v) = (0.3, 0.5);
                        if let Ok((_, nt)) = self.foot(idx, spun.at(u, v), 0) {
                            let flip = dot(nt, fd_normal(&spun, u, v, 1e-6)) < 0.0;
                            return Ok((SurfSpec::Revolution(Box::new(CurveSpec::Circle(oc, cn, x, r)), c, a), Some(flip), false));
                        }
                    }
                    // STEP's toroidal surface cannot represent a spindle torus. A rational
                    // tensor product of two circles represents it exactly, including the
                    // part of the profile that crosses the axis.
                    (SurfSpec::BSpline(torus_surface(n.v("centre"), n.v("axis"), n.v("x_axis"), n.r("major_radius"), n.r("minor_radius"))?), Some(false), false)
                } else {
                    (SurfSpec::Torus(n.v("centre"), unit(n.v("axis")), unit(n.v("x_axis")), n.r("major_radius"), n.r("minor_radius")), Some(false), false)
                }
            }
            "B_SURFACE" => (SurfSpec::BSpline(bsurface(self.p, n)?), Some(false), false),
            "OFFSET_SURF" => {
                let base = self.p.get(n.p("surface"));
                if base.is_some_and(|b| b.name == "BLENDED_EDGE") {
                    // an offset rolling-ball blend is a rolling-ball blend about the same spine
                    return Ok((SurfSpec::Blend(n.p("surface")), None, true));
                }
                if let Some(e) = self.offset_exact(n) {
                    return Ok(e);
                }
                (self.sampled(idx, loops)?, Some(false), true)
            }
            // the section or profile written as it is when STEP has its kind of curve; the
            // surface is then exact, as a sampled one is not (a reader may fail to put the
            // face's edges on a sampled one)
            // A B-spline section gives a B-spline surface, exact and of degree 1 along the
            // sweep, over the face's extent (SolidCraft is slow on extrusions of splines).
            "SWEPT_SURF" => match self.exact_curve(n.p("section")) {
                Some(CurveSpec::BSpline(c)) if !loops.is_empty() => {
                    let d = unit(n.v("sweep"));
                    let pts: Vec<V> = loops.iter().flat_map(|lp| lp.edges.iter().flat_map(|(e, _)| edge_samples(e, 8))).collect();
                    let (u0, u1) = c.domain();
                    let sec: Vec<f64> = (0..=64).map(|i| dot(v3(&c.at(u0 + (u1 - u0) * i as f64 / 64.0)), d)).collect();
                    let along: Vec<f64> = pts.iter().map(|p| dot(*p, d)).collect();
                    let (amin, amax) = (along.iter().copied().fold(f64::INFINITY, f64::min), along.iter().copied().fold(f64::NEG_INFINITY, f64::max));
                    let (smin, smax) = (sec.iter().copied().fold(f64::INFINITY, f64::min), sec.iter().copied().fold(f64::NEG_INFINITY, f64::max));
                    let (lo, hi) = (amin - smax, amax - smin);
                    let pad = 0.05 * (hi - lo) + 1e-6;
                    let (lo, hi) = (lo - pad, hi + pad);
                    let g: Vec<Vec<[f64; 3]>> = c.pts.iter().map(|p| { let p = v3(p); vec![add(p, mul(d, lo)), add(p, mul(d, hi))] }).collect();
                    let w = c.w.as_ref().map(|w| w.iter().map(|x| vec![*x, *x]).collect());
                    let s = nurbs::Surface::new(c.p, 1, c.u.clone(), vec![lo, lo, hi, hi], g, w).map_err(|e| GeomError(e.0))?;
                    (SurfSpec::BSpline(s), Some(false), false)
                }
                Some(c) => (SurfSpec::Extrusion(Box::new(c), unit(n.v("sweep"))), Some(false), false),
                None => (self.sampled(idx, loops)?, Some(false), true),
            },
            // Parasolid runs a spun surface's u along its profile and v round the axis; STEP
            // (and SurfFn::Spun) the other way round, so the natural normals are opposite. A
            // profile circle about a point on the axis is a sphere (Parasolid uses half of the
            // circle, its start and end parameters); one clear of the axis a torus: both are
            // written as such, facing the way Parasolid's normal does. Of the others, a face
            // with two loops round the surface (a band) is sampled: SolidCraft does not take
            // that on a surface of revolution yet.
            "SPUN_SURF" => {
                let (base, axis) = (n.v("base"), unit(n.v("axis")));
                let half = Self::spun_half(n);
                match self.exact_curve(n.p("profile")) {
                    Some(CurveSpec::Circle(o, ..)) if half.is_some() && norm(cross(sub(o, base), axis)) < 1e-9 => {
                        let r = self.p.get(n.p("profile")).map_or(0.0, |c| c.r("radius"));
                        let (f, _) = self.surface_fn(idx)?;
                        let (v0, v1) = half.unwrap_or_default();
                        let (u, v) = (0.3, 0.5 * (v0 + v1));
                        let p = f.at(u, v);
                        let same = dot(fd_normal(&f, u, v, 1e-6), sub(p, o)) > 0.0;
                        let x = n.v("x_axis");
                        let x = unit(sub(x, mul(axis, dot(x, axis))));
                        (SurfSpec::Sphere(o, axis, x, r), Some(same), false)
                    }
                    Some(CurveSpec::Circle(o, cn, _, r)) if half.is_none() && dot(cn, axis).abs() < 1e-9 && dot(cn, sub(o, base)).abs() < 1e-12 && norm(cross(sub(o, base), axis)) > r + 1e-9 => {
                        // a circle in a plane through the axis, clear of it: a torus
                        let (f, dom) = self.surface_fn(idx)?;
                        let (v0, v1) = dom.1.unwrap_or((0.0, 1.0));
                        let (u, v) = (0.3, 0.37 * v0 + 0.63 * v1);
                        let p = f.at(u, v);
                        let c = add(base, mul(axis, dot(sub(o, base), axis)));
                        let big = norm(cross(sub(o, base), axis));
                        let ring = add(c, mul(unit(sub(sub(p, c), mul(axis, dot(sub(p, c), axis)))), big));
                        let same = dot(fd_normal(&f, u, v, 1e-6), sub(p, ring)) > 0.0;
                        let x = n.v("x_axis");
                        let x = unit(sub(x, mul(axis, dot(x, axis))));
                        (SurfSpec::Torus(c, axis, x, big, r), Some(same), false)
                    }
                    Some(c) if half.is_none() && loops_round(loops, base, axis, if let CurveSpec::Circle(o, ..) = c { Some(o) } else { None }) < 2 => {
                        (SurfSpec::Revolution(Box::new(c), base, axis), Some(true), false)
                    }
                    _ => (self.sampled(idx, loops)?, Some(true), true),
                }
            }
            "BLENDED_EDGE" => (SurfSpec::Blend(idx), None, true),
            t => return gerr(format!("surface type {t} not supported")),
        })
    }

    /// The part of a spun surface's profile Parasolid uses, where it gives one (a profile that
    /// crosses the axis, as a circle about a point on it does).
    fn spun_half(n: &Node) -> Option<(f64, f64)> {
        let (a, b) = (n.r("start_param"), n.r("end_param"));
        (a.is_finite() && b.is_finite() && a.abs() < 1e9 && b.abs() < 1e9 && b > a).then_some((a, b))
    }

    /// A curve as STEP writes it, parametrised as curve_fn evaluates it (a swept or spun
    /// surface's parameters follow its curve's); None for one STEP has no entity for.
    fn exact_curve(&self, idx: i64) -> Option<CurveSpec> {
        let n = self.p.get(idx)?;
        match n.name.as_str() {
            "TRIMMED_CURVE" => self.exact_curve(n.p("basis_curve")),
            "LINE" => Some(CurveSpec::Line(n.v("pvec"), n.v("direction"))),
            "CIRCLE" => Some(CurveSpec::Circle(n.v("centre"), unit(n.v("normal")), unit(n.v("x_axis")), n.r("radius"))),
            "ELLIPSE" => Some(CurveSpec::Ellipse(n.v("centre"), unit(n.v("normal")), unit(n.v("x_axis")), n.r("major_radius"), n.r("minor_radius"))),
            "B_CURVE" => bcurve(self.p, n).ok().filter(|c| c.pts[0].len() == 3).map(CurveSpec::BSpline),
            _ => None,
        }
    }

    fn offset_exact(&self, n: &Node) -> Option<(SurfSpec, Option<bool>, bool)> {
        let b = self.p.get(n.p("surface"))?;
        let sign = if b.get("sense").is_some_and(|s| s.ch() == '-') { -1.0 } else { 1.0 };
        let d = n.r("offset") * sign;
        let ok = |s: SurfSpec| Some((s, Some(false), false));
        match b.name.as_str() {
            "PLANE" => {
                let nn = unit(b.v("normal"));
                ok(SurfSpec::Plane(add(b.v("pvec"), mul(nn, d)), nn, unit(b.v("x_axis"))))
            }
            "CYLINDER" if b.r("radius") + d > 1e-9 => ok(SurfSpec::Cylinder(b.v("pvec"), unit(b.v("axis")), unit(b.v("x_axis")), b.r("radius") + d)),
            "SPHERE" if b.r("radius") + d > 1e-9 => ok(SurfSpec::Sphere(b.v("centre"), unit(b.v("axis")), unit(b.v("x_axis")), b.r("radius") + d)),
            "TORUS" if b.r("minor_radius") + d > 1e-9 && b.r("major_radius") > b.r("minor_radius") + d => {
                ok(SurfSpec::Torus(b.v("centre"), unit(b.v("axis")), unit(b.v("x_axis")), b.r("major_radius"), b.r("minor_radius") + d))
            }
            "CONE" => {
                let (ca, sa) = (b.r("cos_half_angle"), b.r("sin_half_angle"));
                if ca == 0.0 {
                    return None; // (the Python raises here, and the face is left out)
                }
                let r = b.r("radius") + d / ca;
                if r > 1e-9 {
                    ok(SurfSpec::Cone(b.v("pvec"), unit(b.v("axis")), unit(b.v("x_axis")), r, sa.atan2(ca)))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn sampled(&mut self, idx: i64, loops: &[Loop]) -> Result<SurfSpec, GeomError> {
        let (f, dom) = self.surface_fn(idx)?;
        let node = self.node(idx, "missing surface")?;
        let (du, mut dv) = dom;
        if du.is_none() && dv.is_none() {
            return gerr(format!("unbounded {} surface", node.name));
        }
        // (an offset of a swept surface is swept the same way: the offset is square to it)
        let mut swept = Some(node);
        for _ in 0..8 {
            match swept {
                Some(n) if n.name == "OFFSET_SURF" => swept = self.p.get(n.p("surface")),
                _ => break,
            }
        }
        let swept = swept.filter(|n| n.name == "SWEPT_SURF");
        if let (None, Some(sw), false) = (dv, swept, loops.is_empty()) {
            if let Some(du) = du {
                let d = unit(sw.v("sweep"));
                let pts: Vec<V> = loops.iter().flat_map(|lp| lp.edges.iter().flat_map(|(e, _)| edge_samples(e, 8))).collect();
                let sec: Vec<f64> = (0..33).map(|i| dot(f.at(du.0 + (du.1 - du.0) * i as f64 / 32.0, 0.0), d)).collect();
                let mx = |v: &mut dyn Iterator<Item = f64>| v.fold(f64::NEG_INFINITY, f64::max);
                let mn = |v: &mut dyn Iterator<Item = f64>| v.fold(f64::INFINITY, f64::min);
                if pts.is_empty() {
                    return gerr("min() arg is an empty sequence");
                }
                let lo = mn(&mut pts.iter().map(|p| dot(*p, d))) - mx(&mut sec.iter().copied());
                let hi = mx(&mut pts.iter().map(|p| dot(*p, d))) - mn(&mut sec.iter().copied());
                let pad = 0.05 * (hi - lo) + 1e-6;
                dv = Some((lo - pad, hi + pad));
            }
        }
        let (Some(du), Some(dv)) = (du, dv) else { return gerr(format!("unbounded {} surface", node.name)) };
        // an offset of a B-surface: sampled where the face is (it may be a small part of a
        // large surface, or reach past its domain), finer
        let base = self.p.get(node.p("surface")).filter(|_| node.name == "OFFSET_SURF");
        let open_b = match base {
            Some(b) if b.name == "B_SURFACE" => matches!(&*self.surface_fn(b.index)?.0, SurfFn::B(s) if s.periodic == [false; 2]),
            _ => false,
        };
        if open_b && !loops.is_empty() {
            let pts: Vec<V> = loops.iter().flat_map(|lp| lp.edges.iter().flat_map(|(e, _)| edge_samples(e, 12))).collect();
            let mut lo = [f64::INFINITY; 2];
            let mut hi = [f64::NEG_INFINITY; 2];
            for p in &pts {
                let (u, v, _, _) = self.foot_uv(idx, *p)?;
                lo = [lo[0].min(u), lo[1].min(v)];
                hi = [hi[0].max(u), hi[1].max(v)];
            }
            if std::env::var_os("SW2SC_TRACE").is_some() {
                let net = match &*f { SurfFn::Offset(b, _) => match &**b { SurfFn::B(s) => (s.g.len(), s.g[0].len()), _ => (0, 0) }, _ => (0, 0) }; eprintln!("trace: offset {} sampled over u {:.4}..{:.4} v {:.4}..{:.4} of {du:?} {dv:?}, net {net:?}", node.index, lo[0], hi[0], lo[1], hi[1]);
            }
            if lo[0] < hi[0] && lo[1] < hi[1] {
                let pad = |a: f64, b: f64, w: f64| (a - 0.25 * (b - a) - 1e-3 * w, b + 0.25 * (b - a) + 1e-3 * w);
                let (eu, ev) = (pad(lo[0], hi[0], du.1 - du.0), pad(lo[1], hi[1], dv.1 - dv.0));
                // (three samples a control point of the base over the extent, at least 40)
                let net = match &*f {
                    SurfFn::Offset(b, _) => match &**b {
                        SurfFn::B(s) => (s.g.len(), s.g[0].len()),
                        _ => (0, 0),
                    },
                    _ => (0, 0),
                };
                let count = |k: usize, e: (f64, f64), d: (f64, f64)| ((3 * k) as f64 * (e.1 - e.0) / (d.1 - d.0)).ceil().clamp(40.0, 240.0) as usize;
                let (nu, nv) = (count(net.0, eu, du), count(net.1, ev, dv));
                let grid: Vec<Vec<V>> = (0..nu)
                    .map(|i| (0..nv).map(|j| at_ext(&f, du, dv, eu.0 + (eu.1 - eu.0) * i as f64 / (nu - 1) as f64, ev.0 + (ev.1 - ev.0) * j as f64 / (nv - 1) as f64)).collect())
                    .collect();
                return Ok(SurfSpec::BSpline(nurbs::interpolate_grid(&grid, 3, false)?));
            }
        }
        Ok(SurfSpec::BSpline(sample_surface(&f, du, dv, 24, 24)?))
    }

    /// The surface an SP-curve (perhaps trimmed) lies on.
    fn sp_surface(&self, c: i64) -> Option<&'a Node> {
        let mut n = self.p.get(c)?;
        for _ in 0..8 {
            if n.name != "TRIMMED_CURVE" {
                break;
            }
            n = self.p.get(n.p("basis_curve"))?;
        }
        (n.name == "SP_CURVE").then(|| self.p.get(n.p("surface"))).flatten()
    }

    fn vertex(&mut self, idx: i64) -> Result<Option<Rc<Vertex>>, GeomError> {
        if idx == 0 {
            return Ok(None);
        }
        if let Some(v) = self.vertices.get(&idx) {
            return Ok(Some(v.clone()));
        }
        let vn = self.p.get(idx);
        let pt = vn.and_then(|v| self.p.get(v.p("point"))).ok_or(GeomError("vertex without point".into()))?;
        let v = Rc::new(Vertex { id: new_id(), point: pt.v("pvec") });
        self.vertices.insert(idx, v.clone());
        Ok(Some(v))
    }

    fn edge(&mut self, idx: i64) -> Result<Rc<Edge>, GeomError> {
        if let Some(&i) = self.edge_at.get(&idx) {
            return Ok(self.edges[i].1.clone());
        }
        let en = self.node(idx, "missing edge")?;
        let fin = self.p.get(en.p("fin")).ok_or(GeomError("edge without fin".into()))?;
        let other = self.p.get(fin.p("other"));
        // edge->fin is a positive fin: its vertex ends the edge; the next fin's vertex starts it
        let end = self.vertex(fin.p("vertex"))?;
        let start = match other {
            Some(o) => self.vertex(o.p("vertex"))?,
            None => end.clone(),
        };
        let mut cidx = en.p("curve");
        // (a negative fin's SP-curve runs against the edge)
        let mut backwards = false;
        if cidx == 0 {
            // tolerant edge: use the SP-curve of a fin, one on a free-form face where there is
            // (the edge then lies exactly on the face a reader finds it hardest to put it on;
            // an analytic face takes the edge's tolerance)
            let (mut f2, mut guard, mut curves) = (Some(fin), 0, Vec::new());
            while let Some(f) = f2 {
                if guard >= 64 || (guard > 0 && f.index == fin.index) {
                    break;
                }
                if f.p("curve") != 0 {
                    curves.push((f.p("curve"), f.c("sense") == '-'));
                }
                f2 = self.p.get(f.p("other"));
                guard += 1;
            }
            let free = |c: &i64| self.sp_surface(*c).is_some_and(|s| !ANALYTIC.contains(&s.name.as_str()));
            // (a ring, though, on a face of revolution where it has one: a reader puts a seam
            // from its vertex across that face, which needs the vertex on it)
            let revolved = |c: &i64| self.sp_surface(*c).is_some_and(|s| ["CYLINDER", "CONE", "SPHERE", "TORUS", "SPUN_SURF"].contains(&s.name.as_str()));
            let ring = fin.p("vertex") == 0 && other.is_none_or(|o| o.p("vertex") == 0);
            // (not one on a blend, which is only sampled where its face is: the curve can't be
            // evaluated there)
            let blend = |c: &i64| {
                let mut s = self.sp_surface(*c);
                for _ in 0..8 {
                    match s {
                        Some(n) if n.name == "OFFSET_SURF" => s = self.p.get(n.p("surface")),
                        _ => break,
                    }
                }
                s.is_some_and(|n| n.name == "BLENDED_EDGE" || n.name == "BLEND_BOUND")
            };
            let usable: Vec<(i64, bool)> = curves.iter().copied().filter(|(c, _)| !blend(c)).collect();
            let curves = if usable.is_empty() { curves } else { usable };
            let picked = if ring { curves.iter().find(|(c, _)| revolved(c)) } else { None };
            let picked = picked.or(curves.iter().find(|(c, _)| free(c))).or(curves.first()).copied().unwrap_or((0, false));
            (cidx, backwards) = picked;
            if std::env::var_os("SW2SC_TRACE").is_some() {
                let kinds: Vec<String> = curves.iter().map(|(c, _)| self.sp_surface(*c).map_or("?".into(), |s| format!("{} {}", s.name, s.index))).collect();
                eprintln!("trace: tolerant edge {idx}: SP-curves on {kinds:?}, took {cidx}");
            }
            if cidx == 0 {
                return gerr("edge without curve");
            }
        }
        let (mut spec, mut ss, approx) = self.edge_curve(cidx, start.as_ref().map(|v| v.point), end.as_ref().map(|v| v.point))?;
        if backwards && approx && start.as_ref().map(|v| v.id) == end.as_ref().map(|v| v.id) {
            // a ring, whose ends do not tell its direction
            ss = !ss;
        }
        if let (CurveSpec::BSpline(c), true, true) = (&spec, approx, en.p("curve") == 0) {
            // a tolerant edge, taken from one face's SP-curve: put it on both faces' surfaces
            let face_surface = |f: Option<&Node>| f.and_then(|f| self.p.get(f.p("loop"))).and_then(|l| self.p.get(l.p("face"))).map(|fc| fc.p("surface")).filter(|s| *s != 0);
            let analytic = |s: i64| self.p.get(s).is_some_and(|s| ANALYTIC.contains(&s.name.as_str()));
            if let (Some(s0), Some(s1)) = (face_surface(Some(fin)), face_surface(other)) {
                // on analytic surfaces only, where the foot of a point is exact (on a free-form
                // one it may be a nearer, wrong one)
                // and by no more than twice the edge's tolerance (where the faces meet at a small
                // angle, the line they share lies far off the edge)
                let tol = en.r("tolerance");
                if self.snap_tolerant_edges && s0 != s1 && analytic(s0) && analytic(s1) && tol > 0.0 {
                    let c = self.snap_to(On::Surfaces(s0, s1), c.clone(), start.as_ref().map(|v| v.point), end.as_ref().map(|v| v.point), Some(2.0 * tol));
                    spec = CurveSpec::BSpline(c);
                }
            }
        }
        if let (CurveSpec::BSpline(c), false, Some(s), Some(e)) = (&spec, approx, &start, &end) {
            spec = CurveSpec::BSpline(trim_to_edge(c, s.point, e.point, ss));
        }
        let (start, end) = if start.is_none() && end.is_none() {
            // ring edge: STEP needs a vertex, on a face of revolution at that surface's seam,
            // or where the face's other loops have theirs (see ring_targets)
            let mut point = self.ring_vertex_point(en, &spec);
            if let Some(q) = self.ring_targets().get(&idx).and_then(|t| t.first()).copied() {
                match &spec {
                    CurveSpec::Circle(c, nn, _, r) => {
                        let d = sub(q, *c);
                        let d = sub(d, mul(*nn, dot(d, *nn)));
                        if norm(d) > 1e-12 {
                            point = add(*c, mul(unit(d), *r));
                        }
                    }
                    CurveSpec::BSpline(c) if approx => {
                        // an approximated ring is fitted again from its vertex round
                        let (t, _) = c.closest(&q, 0);
                        let p = v3(&c.at(t));
                        let (u0, u1) = c.domain();
                        let mut pts: Vec<V> = (0..=128).map(|i| v3(&c.at(u0 + (u1 - u0) * i as f64 / 128.0))).collect();
                        // (a tolerant ring's ends may lie its tolerance apart: closed here)
                        let len = pts.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>();
                        let closed = dist(pts[0], pts[128]) < (0.01 * len).min(1e-4);
                        pts[128] = pts[0];
                        if let Some(c2) = fit_between(&pts, Some(p), Some(p)).ok().filter(|_| closed) {
                            spec = CurveSpec::BSpline(c2);
                            point = p;
                        }
                    }
                    _ => {}
                }
            }
            if std::env::var_os("SW2SC_TRACE").is_some() {
                let kind = match &spec { CurveSpec::Circle(..) => "circle", CurveSpec::BSpline(_) if approx => "approximated", CurveSpec::BSpline(_) => "b-spline", _ => "other" };
                eprintln!("trace: ring {idx} ({kind}): target {:?}, vertex {point:?}", self.ring_targets().get(&idx));
            }
            let v = Rc::new(Vertex { id: new_id(), point });
            (Some(v.clone()), Some(v))
        } else {
            (start, end)
        };
        // a closed edge on a B-spline whose ends lie a little apart (by less than 0.1 mm and 1 %
        // of its length): its ends are put on its vertex, or a reader takes the curve as open
        if let (CurveSpec::BSpline(c), Some(s), Some(e), false) = (&spec, &start, &end, approx) {
            if Rc::ptr_eq(s, e) {
                if let Some(c2) = close_on(c, s.point) {
                    spec = CurveSpec::BSpline(c2);
                }
            }
        }
        let source = self.p.get(cidx).map_or(String::new(), |c| if c.name == "TRIMMED_CURVE" { self.p.get(c.p("basis_curve")).map_or(c.name.clone(), |b| b.name.clone()) } else { c.name.clone() });
        let source = if en.p("curve") == 0 { format!("tolerant {source}") } else { source };
        let source = match self.p.get(cidx) { Some(c) if c.name == "INTERSECTION" => format!("{source} {cidx} on {:?}", c.get("surface").map(|f| f.list().iter().map(|s| s.ptr()).collect::<Vec<_>>()).unwrap_or_default()), _ => source };
        let e = Rc::new(Edge { id: new_id(), start, end, curve: spec, same_sense: ss, approx, source });
        self.edge_at.insert(idx, self.edges.len());
        self.edges.push((idx, e.clone()));
        Ok(e)
    }

    fn ring_vertex_point(&self, en: &Node, spec: &CurveSpec) -> V {
        let (c, nn, xe, a, b, is_circle) = match spec {
            CurveSpec::Circle(c, n, x, r) => (*c, *n, *x, *r, *r, true),
            CurveSpec::Ellipse(c, n, x, a, b) => (*c, *n, *x, *a, *b, false),
            _ => return curve_point(spec),
        };
        let (mut fin, mut guard) = (self.p.get(en.p("fin")), 0);
        while let Some(f) = fin {
            if guard >= 16 {
                break;
            }
            if let Some(lp) = self.p.get(f.p("loop")) {
                let sn = self.p.get(lp.p("face")).and_then(|fc| self.p.get(fc.p("surface")));
                if let Some(sn) = sn.filter(|s| ["CYLINDER", "CONE", "SPHERE", "TORUS"].contains(&s.name.as_str())) {
                    let x = sn.v("x_axis");
                    let xp = sub(x, mul(nn, dot(x, nn)));
                    if norm(xp) > 1e-9 {
                        let xp = unit(xp);
                        if is_circle {
                            return add(c, mul(xp, a));
                        }
                        let ye = cross(nn, xe);
                        let ang = dot(xp, ye).atan2(dot(xp, xe));
                        return add(c, add(mul(xe, a * ang.cos()), mul(ye, b * ang.sin())));
                    }
                }
            }
            fin = self.p.get(f.p("other"));
            guard += 1;
        }
        curve_point(spec)
    }

    /// Where ring edges (closed, with no vertex in the file) get their vertex. A reader that
    /// puts a seam on a face winding round its surface needs the face's loops to have vertices
    /// at one angle, so a ring's vertex goes where a vertex of another loop of a face of it is,
    /// at the same angle (round the face's axis; round the tube, for a ring round a torus's
    /// tube), and on from ring to ring through the faces they bound (along a run of pipe).
    /// Rings no such vertex reaches take the first one's place.
    fn ring_targets(&mut self) -> &HashMap<i64, Vec<V>> {
        if self.rings.is_none() {
            let r = self.find_ring_targets();
            self.rings = Some(r);
        }
        self.rings.as_ref().expect("ring targets")
    }

    fn find_ring_targets(&mut self) -> HashMap<i64, Vec<V>> {
        struct RingFace {
            frame: RingFrame,
            rings: Vec<i64>,
            /// the vertices of each of the face's other loops
            others: Vec<Vec<V>>,
        }
        let mut faces: Vec<RingFace> = vec![];
        let mut ring_faces: HashMap<i64, Vec<usize>> = HashMap::new();
        let face_idx: Vec<i64> = self.p.of_type("FACE").iter().map(|n| n.index).collect();
        for fi in face_idx {
            let Some(fnode) = self.p.get(fi) else { continue };
            let Some(sn) = self.p.get(fnode.p("surface")) else { continue };
            let (o, a, big) = match sn.name.as_str() {
                "CYLINDER" | "CONE" => (sn.v("pvec"), unit(sn.v("axis")), 0.0),
                "SPHERE" => (sn.v("centre"), unit(sn.v("axis")), 0.0),
                "TORUS" => (sn.v("centre"), unit(sn.v("axis")), sn.r("major_radius")),
                "SPUN_SURF" => {
                    // (a circle spun about an axis clear of it is a torus)
                    let (b, a) = (sn.v("base"), unit(sn.v("axis")));
                    match self.exact_curve(sn.p("profile")) {
                        Some(CurveSpec::Circle(c, ..)) => {
                            // (its centre: on the axis, level with the circle's)
                            let d = sub(c, b);
                            (add(b, mul(a, dot(d, a))), a, norm(sub(d, mul(a, dot(d, a)))))
                        }
                        _ => (b, a, 0.0),
                    }
                }
                _ => continue,
            };
            let (mut rings, mut others) = (vec![], vec![]);
            let (mut li, mut guard) = (fnode.p("loop"), 0);
            while li != 0 && guard < 100000 {
                let Some(ln) = self.p.get(li) else { break };
                let first = ln.p("fin");
                if let Some(f) = self.p.get(first) {
                    if f.p("edge") != 0 && f.p("vertex") == 0 && f.p("forward") == first {
                        // (a laminar ring merged with another is that one)
                        rings.push(self.merged_edge(f.p("edge")).0);
                    } else {
                        let (mut vs, mut cur, mut g2) = (vec![], first, 0);
                        while let Some(fc) = self.p.get(cur) {
                            if let Some(p) = self.p.get(fc.p("vertex")).and_then(|v| self.p.get(v.p("point"))) {
                                vs.push(p.v("pvec"));
                            }
                            cur = fc.p("forward");
                            g2 += 1;
                            if cur == first || cur == 0 || g2 > 100000 {
                                break;
                            }
                        }
                        if !vs.is_empty() {
                            others.push(vs);
                        }
                    }
                }
                li = ln.p("next");
                guard += 1;
            }
            if rings.is_empty() || (rings.len() < 2 && others.is_empty()) {
                continue;
            }
            for e in &rings {
                ring_faces.entry(*e).or_default().push(faces.len());
            }
            faces.push(RingFace { frame: RingFrame::new(o, a, big), rings, others });
        }
        // each ring: a circle, or samples round it
        let mut ids: Vec<i64> = ring_faces.keys().copied().collect();
        ids.sort();
        let mut geo: HashMap<i64, RingGeo> = HashMap::new();
        let mut first_point: HashMap<i64, V> = HashMap::new();
        for e in &ids {
            if let Some((g, p)) = self.ring_geo(*e) {
                first_point.insert(*e, p);
                geo.insert(*e, g);
            }
        }
        // on a torus, rings round its tube are placed by the angle round the tube
        for f in faces.iter_mut() {
            let n = f.rings.iter().find_map(|e| geo.get(e).and_then(ring_normal));
            f.frame.tube = f.frame.big > 0.0 && n.is_some_and(|n| dot(n, f.frame.a).abs() < 0.7);
        }
        // each ring's vertex: from the first vertex of another loop of a face of it, and on
        // through the faces it bounds to their other rings
        let mut out: HashMap<i64, Vec<V>> = HashMap::new();
        let mut queue = std::collections::VecDeque::new();
        for f in &faces {
            if let Some(p) = f.others.first().and_then(|l| l.first()) {
                let th = f.frame.angle(*p);
                for e in &f.rings {
                    if let (false, Some(g)) = (out.contains_key(e), geo.get(e)) {
                        if let Some(q) = f.frame.at(th, g) {
                            out.insert(*e, vec![q]);
                            queue.push_back(*e);
                        }
                    }
                }
            }
        }
        let mut rest = ids.iter();
        loop {
            while let Some(e) = queue.pop_front() {
                let p = out[&e][0];
                for fi in ring_faces.get(&e).into_iter().flatten() {
                    let f = &faces[*fi];
                    let th = f.frame.angle(p);
                    for e2 in &f.rings {
                        if let (false, Some(g)) = (out.contains_key(e2), geo.get(e2)) {
                            if let Some(q) = f.frame.at(th, g) {
                                out.insert(*e2, vec![q]);
                                queue.push_back(*e2);
                            }
                        }
                    }
                }
            }
            // a run no other loop's vertex reaches starts where its first ring has its vertex
            let Some(e) = rest.by_ref().find(|e| !out.contains_key(*e) && first_point.contains_key(*e)) else { break };
            out.insert(*e, vec![first_point[e]]);
            queue.push_back(*e);
        }
        // where a face's loops still have no vertices at one angle (a ring between two faces
        // that each place it otherwise), its rings get another vertex there
        for f in &faces {
            let near = |p: &V, th: f64| ((f.frame.angle(*p) - th + PI).rem_euclid(2.0 * PI) - PI).abs() < 1e-6;
            let loops: Vec<Vec<V>> = f.others.iter().cloned().chain(f.rings.iter().map(|e| out.get(e).cloned().unwrap_or_default())).collect();
            let cands: Vec<f64> = loops.iter().flatten().map(|p| f.frame.angle(*p)).collect();
            let Some(best) = cands.iter().copied().max_by_key(|th| loops.iter().filter(|l| l.iter().any(|p| near(p, *th))).count()) else { continue };
            if std::env::var_os("SW2SC_TRACE").is_some() {
                let show = |l: &Vec<V>| l.iter().map(|p| format!("{:.1}", f.frame.angle(*p).to_degrees())).collect::<Vec<_>>().join(",");
                eprintln!("trace: ring face (o {:?} a {:?} big {:.5} tube {}): rings {:?} at {}; other loops at {}; best {:.1}", f.frame.o, f.frame.a, f.frame.big, f.frame.tube, f.rings, f.rings.iter().map(|e| out.get(e).map_or("-".into(), show)).collect::<Vec<_>>().join(" | "), f.others.iter().map(show).collect::<Vec<_>>().join(" | "), best.to_degrees());
            }
            for e in &f.rings {
                let (Some(ts), Some(g)) = (out.get_mut(e), geo.get(e)) else { continue };
                if ts.len() < 4 && !ts.iter().any(|p| near(p, best)) {
                    if let Some(q) = f.frame.at(best, g) {
                        ts.push(q);
                    }
                }
            }
        }
        out
    }

    /// A ring with more than one vertex (see find_ring_targets): its pieces between them, in
    /// the ring's direction from its first vertex.
    fn ring_pieces(&mut self, idx: i64, e: &Rc<Edge>) -> Option<Vec<Rc<Edge>>> {
        if let Some(p) = self.pieces.get(&idx) {
            return Some(p.clone());
        }
        let extra: Vec<V> = self.ring_targets().get(&idx).filter(|t| t.len() > 1)?[1..].to_vec();
        let v0 = e.start.clone()?;
        let ss = e.same_sense;
        // (key along the edge from v0, point on the curve, its curve parameter)
        let mut at: Vec<(f64, V, f64)> = vec![];
        let span;
        match &e.curve {
            CurveSpec::Circle(c, n, x, r) => {
                let y = cross(*n, *x);
                let ang = |p: V| dot(sub(p, *c), y).atan2(dot(sub(p, *c), *x));
                let a0 = ang(v0.point);
                for p in extra {
                    let d = sub(sub(p, *c), mul(*n, dot(sub(p, *c), *n)));
                    if norm(d) < 1e-12 {
                        continue;
                    }
                    let q = add(*c, mul(unit(d), *r));
                    let k = if ss { (ang(q) - a0).rem_euclid(2.0 * PI) } else { (a0 - ang(q)).rem_euclid(2.0 * PI) };
                    at.push((k, q, 0.0));
                }
                span = 2.0 * PI;
            }
            CurveSpec::BSpline(cv) => {
                let (lo, hi) = cv.domain();
                if dist(v3(&cv.at(if ss { lo } else { hi })), v0.point) > 1e-7 {
                    return None;
                }
                for p in extra {
                    let (t, _) = cv.closest(&p, 0);
                    let k = if ss { t - lo } else { hi - t };
                    at.push((k, v3(&cv.at(t)), t));
                }
                span = hi - lo;
            }
            _ => return None,
        }
        at.sort_by(|a, b| a.0.total_cmp(&b.0));
        at.dedup_by(|a, b| a.0 - b.0 < 1e-9 * span);
        at.retain(|a| a.0 > 1e-9 * span && a.0 < span * (1.0 - 1e-9));
        if at.is_empty() {
            return None;
        }
        let mut vs = vec![(v0.clone(), if let CurveSpec::BSpline(cv) = &e.curve { if ss { cv.domain().0 } else { cv.domain().1 } } else { 0.0 })];
        for (_, q, t) in &at {
            vs.push((Rc::new(Vertex { id: new_id(), point: *q }), *t));
        }
        let n = vs.len();
        let mut out = vec![];
        for i in 0..n {
            let (s, ts) = vs[i].clone();
            let (en, mut te) = vs[(i + 1) % n].clone();
            let curve = match &e.curve {
                CurveSpec::BSpline(cv) => {
                    let (lo, hi) = cv.domain();
                    if i + 1 == n {
                        te = if ss { hi } else { lo };
                    }
                    let (a, b) = if ss { (ts, te) } else { (te, ts) };
                    CurveSpec::BSpline(cv.sub(a.max(lo), b.min(hi)).ok()?)
                }
                c => c.clone(),
            };
            out.push(Rc::new(Edge { id: new_id(), start: Some(s), end: Some(en), curve, same_sense: ss, approx: e.approx, source: e.source.clone() }));
        }
        self.pieces.insert(idx, out.clone());
        Some(out)
    }

    fn lp(&mut self, idx: i64) -> Result<Loop, GeomError> {
        let ln = self.node(idx, "missing loop")?;
        let first = ln.p("fin");
        if let Some(fnode) = self.p.get(first) {
            if fnode.p("edge") == 0 {
                return Ok(Loop { edges: vec![], vertex: self.vertex(fnode.p("vertex"))? });
            }
        }
        let (mut out, mut cur, mut guard) = (Vec::new(), first, 0);
        loop {
            let f = self.p.get(cur).ok_or(GeomError("broken fin ring".into()))?;
            let (ei, flip) = self.merged_edge(f.p("edge"));
            let e = self.edge(ei)?;
            let fwd = (f.c("sense") != '-') != flip;
            match self.ring_pieces(ei, &e) {
                Some(ps) if fwd => out.extend(ps.into_iter().map(|p| (p, true))),
                Some(ps) => out.extend(ps.into_iter().rev().map(|p| (p, false))),
                None => out.push((e, fwd)),
            }
            cur = f.p("forward");
            guard += 1;
            if cur == first || cur == 0 || guard > 100000 {
                break;
            }
        }
        Ok(Loop { edges: out, vertex: None })
    }

    /// A point inside face `idx` (metres), clear of its edges, or None: for a SolidCraft face
    /// appearance, which finds its face again by a point on it. Parasolid keeps a face on the left
    /// of its fins seen from outside, so from the middle of an edge the point steps left of the
    /// fin's direction, square to the face's outward normal, by `step` (at most a fifth of the
    /// edge), and back onto the surface; a point near any of the face's edges is refused and the
    /// next edge, longest first, is tried. Python `Converter.face_point`.
    pub fn face_point(&mut self, idx: i64, step: f64) -> Option<V> {
        let fnode = self.p.get(idx).filter(|n| n.name == "FACE")?;
        let sidx = fnode.p("surface");
        let snode = self.p.get(sidx)?;
        let natural = (fnode.c("sense") != '-') == sense_plus(snode);
        let (mut rims, mut bound) = (Vec::new(), Vec::new());
        let (mut li, mut guard) = (fnode.p("loop"), 0);
        while li != 0 && guard < 100000 {
            let lp = self.lp(li).ok()?;
            for (e, fwd) in &lp.edges {
                if e.start.is_none() || e.end.is_none() {
                    continue;
                }
                let mut s = edge_samples(e, 17);
                if s.len() < 17 {
                    continue;
                }
                if !fwd {
                    s.reverse();
                }
                bound.extend(s.iter().copied());
                let length: f64 = s.windows(2).map(|w| norm(sub(w[1], w[0]))).sum();
                rims.push((length, s));
            }
            li = self.p.get(li)?.p("next");
            guard += 1;
        }
        rims.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (length, s) in &rims {
            if *length <= 0.0 {
                continue;
            }
            let (p, t) = (s[8], sub(s[9], s[7]));
            let n0 = match self.exact_normal(snode, p) {
                Some(n) => n,
                None => match self.foot(sidx, p, 0) {
                    Ok((_q, n)) => n,
                    Err(_) => continue,
                },
            };
            let n = if natural { n0 } else { mul(n0, -1.0) };
            let d = cross(n, t);
            if norm(d) < 1e-12 {
                continue;
            }
            let h = step.min(0.2 * length);
            let Ok((q, _n)) = self.foot(sidx, add(p, mul(unit(d), h)), 0) else { continue };
            let clear = bound.iter().map(|b| norm(sub(q, *b))).fold(f64::INFINITY, f64::min) >= 0.4 * h;
            if q.iter().all(|c| c.is_finite() && c.abs() < 1e6) && clear {
                return Some(q);
            }
        }
        None
    }

    /// The edge a loop uses for edge `idx`, and whether it runs against it. Some solids (taken
    /// over from other systems) have two laminar edges, each with one face, where the faces
    /// meet: on the same vertices and along the same curve. STEP has no such edge in a closed
    /// shell, so the second of the two is written as the first.
    fn merged_edge(&mut self, idx: i64) -> (i64, bool) {
        if self.merged.is_none() {
            let mut m = HashMap::new();
            // laminar edges by their vertices
            let mut by_vx: HashMap<(i64, i64), Vec<i64>> = HashMap::new();
            for en in self.p.of_type("EDGE") {
                let Some(f) = self.p.get(en.p("fin")) else { continue };
                let o = self.p.get(f.p("other"));
                let laminar = f.p("loop") == 0 || o.is_none_or(|o| o.p("loop") == 0);
                if laminar {
                    let a = f.p("vertex");
                    let b = o.map_or(a, |o| o.p("vertex"));
                    by_vx.entry((a.min(b), a.max(b))).or_default().push(en.index);
                }
            }
            let mut groups: Vec<Vec<i64>> = by_vx.into_values().filter(|g| g.len() >= 2).collect();
            groups.sort();
            for g in groups {
                let mut left: Vec<i64> = g;
                while let Some(a) = left.pop() {
                    let Some((pa, ring_a)) = self.laminar_samples(a) else { continue };
                    let ta = self.p.get(a).map_or(0.0, |n| n.r("tolerance")).max(0.0);
                    let mut found = None;
                    for (i, b) in left.iter().enumerate() {
                        let Some((pb, ring_b)) = self.laminar_samples(*b) else { continue };
                        if ring_a != ring_b || (!ring_a && pa.len() != pb.len()) || pa.len() < 2 || pb.len() < 2 {
                            continue;
                        }
                        let tb = self.p.get(*b).map_or(0.0, |n| n.r("tolerance")).max(0.0);
                        // (apart by their tolerances, or by up to 0.1 mm and a hundredth of
                        // their length: such pairs lie some hundredths of a millimetre apart,
                        // and the next edge at their vertices centimetres)
                        let len = pa.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>();
                        let tol = (2.0 * (ta + tb)).max((0.01 * len).min(1e-4));
                        let (same, back) = if ring_a {
                            // rings, whose vertices may lie apart: how far each runs from the
                            // other, and which way
                            let d = pa.iter().map(|p| off_polyline(*p, &pb)).chain(pb.iter().map(|q| off_polyline(*q, &pa))).fold(0.0, f64::max);
                            let j = (0..pb.len() - 1).min_by(|x, y| dist(pb[*x], pa[0]).total_cmp(&dist(pb[*y], pa[0]))).unwrap_or(0);
                            if dot(sub(pa[1], pa[0]), sub(pb[j + 1], pb[j])) >= 0.0 { (d, f64::INFINITY) } else { (f64::INFINITY, d) }
                        } else {
                            (pa.iter().zip(&pb).map(|(p, q)| dist(*p, *q)).fold(0.0, f64::max), pa.iter().zip(pb.iter().rev()).map(|(p, q)| dist(*p, *q)).fold(0.0, f64::max))
                        };
                        if std::env::var_os("SW2SC_TRACE").is_some() {
                            eprintln!("trace: laminar edges {a} and {b}: apart {same:.2e} along, {back:.2e} against (tolerance {tol:.2e})");
                        }
                        let d = same.min(back);
                        if d <= tol && found.is_none_or(|(_, _, f)| d < f) {
                            found = Some((i, back < same, d));
                        }
                    }
                    if let Some((i, flip, _)) = found {
                        let b = left.remove(i);
                        m.insert(b, (a, flip));
                    }
                }
            }
            self.merged = Some(m);
        }
        self.merged.as_ref().and_then(|m| m.get(&idx).copied()).unwrap_or((idx, false))
    }

    /// A laminar edge's points: round it, for a ring with no vertex (true); else from its
    /// start to its end.
    fn laminar_samples(&mut self, e: i64) -> Option<(Vec<V>, bool)> {
        let en = self.p.get(e)?;
        let f = self.p.get(en.p("fin"))?;
        let ring = f.p("vertex") == 0 && self.p.get(f.p("other")).is_none_or(|o| o.p("vertex") == 0);
        if ring {
            let (g, _) = self.ring_geo(e)?;
            return Some((ring_polyline(&g), true));
        }
        let ed = self.edge(e).ok()?;
        Some((edge_samples(&ed, 9), false))
    }

    /// A ring edge's geometry, and where its vertex goes when nothing else places it.
    fn ring_geo(&mut self, e: i64) -> Option<(RingGeo, V)> {
        let en = self.p.get(e)?;
        let mut cidx = en.p("curve");
        let (mut f2, mut guard) = (self.p.get(en.p("fin")), 0);
        while cidx == 0 && guard < 64 {
            let Some(f) = f2 else { break };
            cidx = f.p("curve");
            f2 = self.p.get(f.p("other"));
            guard += 1;
        }
        match self.exact_curve(cidx) {
            Some(spec @ CurveSpec::Circle(c, n, _, r)) => Some((RingGeo::Circle(c, n, r), self.ring_vertex_point(en, &spec))),
            _ => {
                let Ok((f, Some((a, b)))) = self.curve_fn(cidx) else { return None };
                let pts: Vec<V> = (0..=256).map(|i| f.at(a + (b - a) * i as f64 / 256.0)).collect();
                let p = pts[0];
                Some((RingGeo::Samples(pts), p))
            }
        }
    }

    fn face(&mut self, idx: i64) -> Result<Face, GeomError> {
        let fnode = self.node(idx, "missing face")?;
        let sidx = fnode.p("surface");
        let snode = self.p.get(sidx).ok_or(GeomError("face without surface".into()))?;
        let mut loops = Vec::new();
        let (mut li, mut guard) = (fnode.p("loop"), 0);
        while li != 0 && guard < 100000 {
            loops.push(self.lp(li)?);
            li = self.node(li, "missing loop")?.p("next");
            guard += 1;
        }
        let (spec, flip, approx) = self.face_surface(sidx, &loops)?;
        let natural = (fnode.c("sense") != '-') == sense_plus(snode);
        let colour = colour(self.p, fnode);
        if let SurfSpec::Blend(b) = spec {
            let bn = self.node(b, "missing blend")?;
            let s = self.blend_surface(bn, &loops, sidx)?;
            let spec = SurfSpec::BSpline(s);
            let same = self.orient_by_neighbours(&spec, &loops, idx);
            return Ok(Face { surface: spec, same_sense: same, loops, approx: true, source: format!("{} {sidx}", snode.name), colour });
        }
        let same = natural != flip.unwrap_or(false);
        if let Some(one) = seam_band(&spec, same, &loops) {
            loops = vec![one];
        }
        Ok(Face { surface: spec, same_sense: same, loops, approx, source: format!("{} {sidx}", snode.name), colour })
    }

    fn blend_surface(&mut self, sn: &Node, loops: &[Loop], source_surface: i64) -> Result<Surface, GeomError> {
        match self.blend_surface_exact(sn, loops) {
            Ok(s) => Ok(blend_boundary_surface(s, loops, source_surface)),
            Err(e) => {
                let id = sn.i("node_id");
                self.warn(format!("fillet {id}: exact construction failed ({}); fitted instead", e.0));
                self.blend_surface_fit(sn, loops, source_surface)
            }
        }
    }

    /// Rolling-ball blend: for each spine point C, the arc of radius r about C from its foot on
    /// one supporting surface to its foot on the other.
    fn blend_surface_exact(&mut self, sn: &Node, loops: &[Loop]) -> Result<Surface, GeomError> {
        let idx = sn.index;
        let r = self.blend_radius(sn);
        if r <= 0.0 {
            return gerr("no radius");
        }
        let bpts: Vec<V> = loops.iter().flat_map(|lp| lp.edges.iter().flat_map(|(e, _)| edge_samples(e, 9))).collect();
        if bpts.len() < 3 {
            return gerr("no boundary");
        }
        let sp = self.p.get(sn.p("spine"));
        let spine = match sp {
            Some(s) if s.name == "LINE" => Self::line_spine(s, &bpts),
            _ => self.spine_polyline(idx)?,
        };
        if spine.len() < 2 {
            return gerr("no spine");
        }
        let mut gaps: Vec<f64> = bpts.iter().map(|q| project_param(&spine, *q).1).collect();
        gaps.sort_by(f64::total_cmp);
        let mut r_face = gaps[gaps.len() / 2];
        if (r_face - r).abs() > 0.02 * r {
            if r_face <= 0.0 {
                return gerr("face lies on the spine");
            }
        } else {
            r_face = r;
        }
        let params: Vec<f64> = bpts.iter().map(|q| project_param(&spine, *q).0).collect();
        let n_seg = (spine.len() - 1) as f64;
        let closed = dist(spine[0], spine[spine.len() - 1]) < 1e-9;
        let mut lo = params.iter().copied().fold(f64::INFINITY, f64::min);
        let mut hi = params.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let (face_lo, face_hi) = (lo, hi);
        let whole = if closed && (hi - lo > 0.9 * n_seg || runs_round(&spine, loops)) {
            lo = 0.0;
            hi = n_seg;
            true
        } else {
            let pad = 0.03 * (hi - lo) + 0.25;
            lo = (lo - pad).max(0.0);
            hi = (hi + pad).min(n_seg);
            false
        };
        if hi - lo < 1e-9 {
            return gerr("face covers no spine");
        }
        let (s0, s1) = Self::surfaces(sn)?;
        let (d0, d1) = self.blend_targets(sn)?;
        // a row per radius along the face (at least 49)
        let span: f64 = (0..64).map(|i| dist(at(&spine, lo + (hi - lo) * i as f64 / 64.0), at(&spine, lo + (hi - lo) * (i + 1) as f64 / 64.0))).sum();
        let (rows_n, cols_n) = (((span / r).ceil() as usize + 1).clamp(49, 601), 25usize);
        let mut rows = Vec::new();
        for i in 0..rows_n {
            let c = at(&spine, lo + (hi - lo) * i as f64 / (rows_n - 1) as f64);
            let c = self.solve_two(c, s0, d0, s1, d1, 12)?;
            let (f0, _) = self.foot(s0, c, 0)?;
            let (f1, _) = self.foot(s1, c, 0)?;
            // (past the face's ends, where the surface is only extended, the supports may be
            // extended too, and the blend there is only overlap)
            let s = lo + (hi - lo) * i as f64 / (rows_n - 1) as f64;
            let on_face = (face_lo..=face_hi).contains(&s);
            if on_face && ((dist(f0, c) - r).abs() > 1e-3 * r || (dist(f1, c) - r).abs() > 1e-3 * r) {
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    let names: Vec<String> = [s0, s1].iter().map(|s| self.p.get(*s).map_or("?".into(), |x| format!("{} {}", x.name, x.index))).collect();
                    eprintln!("trace: blend {idx} row {i}/{rows_n}: r {r:.4e} targets {d0:.4e} {d1:.4e}, feet at {:.4e} {:.4e} on {names:?}, spine {} points, span {span:.3e}", dist(f0, c), dist(f1, c), spine.len());
                }
                return gerr("supports are not at the blend radius from the spine");
            }
            let (a, b) = (unit(sub(f0, c)), unit(sub(f1, c)));
            let mut ang = dot(a, b).clamp(-1.0, 1.0).acos();
            let ta = at(&spine, lo + (hi - lo) * i.saturating_sub(1) as f64 / (rows_n - 1) as f64);
            let tb = at(&spine, lo + (hi - lo) * (i + 1).min(rows_n - 1) as f64 / (rows_n - 1) as f64);
            let tdir = unit(sub(tb, ta));
            if ang < 1e-7 {
                // the feet one point: the ball fills both supports (a pipe of the blend's radius bent
                // round a corner): the tube of that radius round the spine (see the Python)
                let mut g: V = match sp {
                    Some(s) if s.get("normal").is_some() => s.v("normal"),
                    _ => [0.0, 0.0, 1.0],
                };
                if dot(g, tdir).abs() > 0.999 {
                    g = if tdir[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                }
                let u1 = unit(sub(g, mul(tdir, dot(g, tdir))));
                let u2 = cross(tdir, u1);
                rows.push(
                    (0..cols_n)
                        .map(|k| {
                            let t = 2.0 * PI * k as f64 / (cols_n - 1) as f64;
                            add(c, mul(add(mul(u1, t.cos()), mul(u2, t.sin())), r_face))
                        })
                        .collect::<Vec<V>>(),
                );
                continue;
            }
            let bperp = if ang > PI - 1e-7 {
                // the feet opposite each other (a full round between parallel faces): the half
                // circle square to the spine, on the side the face's own boundary is (see the Python)
                let yv = unit(cross(tdir, a));
                let near = |p: V| bpts.iter().map(|q| dist(p, *q)).fold(f64::INFINITY, f64::min);
                let (up, down) = (near(add(c, mul(yv, r_face))), near(add(c, mul(yv, -r_face))));
                ang = PI;
                if up <= down { yv } else { mul(yv, -1.0) }
            } else {
                unit(sub(b, mul(a, dot(a, b))))
            };
            let ext = 0.04 * ang;
            rows.push(
                (0..cols_n)
                    .map(|k| {
                        let t = -ext + (ang + 2.0 * ext) * k as f64 / (cols_n - 1) as f64;
                        add(c, mul(add(mul(a, t.cos()), mul(bperp, t.sin())), r_face))
                    })
                    .collect::<Vec<V>>(),
            );
        }
        if !whole {
            rows = extend_rows(rows, 0.02);
        }
        // (a ring whose last row is its first, point for point, has no ends)
        let ring = whole && rows[0].iter().zip(&rows[rows.len() - 1]).all(|(a, b)| dist(*a, *b) < 1e-9);
        Ok(nurbs::interpolate_grid(&rows, 3, ring)?)
    }

    fn blend_surface_fit(&mut self, sn: &Node, loops: &[Loop], source_surface: i64) -> Result<Surface, GeomError> {
        let r0 = self.range(sn, 0);
        let mut r = if !is_null(r0) { r0.abs() } else { 0.0 };
        let spine_idx = sn.p("spine");
        let spine = self.p.get(spine_idx).ok_or(GeomError("blend without spine".into()))?;
        let centres = if spine.name == "INTERSECTION" {
            self.chart_points(spine)?
        } else {
            let (cfn, dom) = self.curve_fn(spine_idx)?;
            let dom = match dom {
                Some(d) => d,
                None => {
                    // limit to the face's extent along a line spine
                    let pts: Vec<V> = loops.iter().flat_map(|lp| lp.edges.iter().filter_map(|(e, _)| e.start.as_ref().map(|s| s.point))).collect();
                    let p0 = cfn.at(0.0);
                    let d = sub(cfn.at(1.0), p0);
                    let mut ts = Vec::new();
                    for p in &pts {
                        ts.push(div(dot(sub(*p, p0), d), dot(d, d))?);
                    }
                    if ts.is_empty() {
                        ts = vec![0.0, 1.0];
                    }
                    (ts.iter().copied().fold(f64::INFINITY, f64::min), ts.iter().copied().fold(f64::NEG_INFINITY, f64::max))
                }
            };
            (0..33).map(|i| cfn.at(dom.0 + (dom.1 - dom.0) * i as f64 / 32.0)).collect()
        };
        let centres = resample(&centres, 48);
        let bpts: Vec<V> = loops.iter().flat_map(|lp| lp.edges.iter().flat_map(|(e, _)| edge_samples(e, 12))).collect();
        if bpts.len() < 4 {
            return gerr("blend face without boundary");
        }
        let stride = 1.max(centres.len() / 12);
        let mut dists: Vec<f64> = centres.iter().step_by(stride).map(|c| bpts.iter().map(|p| dist(*c, *p)).fold(f64::INFINITY, f64::min)).collect();
        dists.sort_by(f64::total_cmp);
        let measured = if dists.is_empty() { r } else { dists[dists.len() / 2] };
        if r <= 0.0 || (measured - r).abs() > 0.02 * r {
            r = measured;
        }
        if r <= 0.0 {
            return gerr("blend radius is zero");
        }
        let mut rows = Vec::new();
        for c in &centres {
            let mut near: Vec<V> = bpts.iter().copied().filter(|p| (dist(*p, *c) - r).abs() < (0.02 * r).max(1e-7)).collect();
            if near.len() < 2 {
                let mut s = bpts.clone();
                s.sort_by(|a, b| (dist(*a, *c) - r).abs().total_cmp(&(dist(*b, *c) - r).abs()));
                near = s.into_iter().take(6).collect();
            }
            let dirs: Vec<V> = near.iter().map(|p| unit(sub(*p, *c))).collect();
            let mut best: Option<(V, V)> = None;
            let mut best_key = f64::NEG_INFINITY;
            for i in 0..dirs.len() {
                for y in &dirs[i + 1..] {
                    let k = -dot(dirs[i], *y);
                    if best.is_none() || k > best_key {
                        best = Some((dirs[i], *y));
                        best_key = k;
                    }
                }
            }
            let (a, b) = best.unwrap_or((dirs[0], dirs[dirs.len() - 1]));
            let ang = dot(a, b).clamp(-1.0, 1.0).acos();
            if ang < 1e-6 {
                rows.push(vec![add(*c, mul(a, r)); 9]);
                continue;
            }
            let ax = unit(cross(a, b));
            let bperp = cross(ax, a);
            let ext = 0.08 * ang;
            rows.push(
                (0..9)
                    .map(|k| {
                        let th = -ext + (ang + 2.0 * ext) * k as f64 / 8.0;
                        add(*c, mul(add(mul(a, th.cos()), mul(bperp, th.sin())), r))
                    })
                    .collect(),
            );
        }
        let rows = extend_rows(rows, 0.04);
        let fitted = nurbs::interpolate_grid(&rows, 3, false)?;
        Ok(blend_boundary_surface(fitted, loops, source_surface))
    }

    /// Orientation of a fitted surface: match the outward normal of a tangent neighbour.
    fn orient_by_neighbours(&self, spec: &SurfSpec, loops: &[Loop], face_idx: i64) -> bool {
        let SurfSpec::BSpline(surf) = spec else { return true };
        let mut votes = 0i64;
        for lp in loops {
            for (e, _) in &lp.edges {
                let Some((p, n_out)) = self.neighbour_normal(e, face_idx) else { continue };
                let Some(n_fit) = surface_normal_near(surf, p, 12) else { continue };
                votes += if dot(n_fit, n_out) > 0.0 { 1 } else { -1 };
            }
        }
        votes >= 0
    }

    fn neighbour_normal(&self, edge: &Rc<Edge>, face_idx: i64) -> Option<(V, V)> {
        let eidx = self.edges.iter().find(|(_, e)| Rc::ptr_eq(e, edge))?.0;
        let en = self.p.get(eidx)?;
        let (mut fin, mut guard) = (self.p.get(en.p("fin")), 0);
        while let Some(f) = fin {
            if guard >= 16 {
                break;
            }
            if let Some(lp) = self.p.get(f.p("loop")) {
                if lp.p("face") != face_idx {
                    let fnode = self.p.get(lp.p("face"))?;
                    if let Some(sn) = self.p.get(fnode.p("surface")) {
                        if ["PLANE", "CYLINDER", "SPHERE", "TORUS", "CONE", "B_SURFACE"].contains(&sn.name.as_str()) {
                            let p = edge_samples(edge, 2)[1];
                            if let Some(n) = self.exact_normal(sn, p) {
                                let natural = (fnode.c("sense") != '-') == sense_plus(sn);
                                return Some((p, if natural { n } else { mul(n, -1.0) }));
                            }
                        }
                    }
                }
            }
            fin = self.p.get(f.p("other"));
            guard += 1;
        }
        None
    }

    fn exact_normal(&self, s: &Node, p: V) -> Option<V> {
        match s.name.as_str() {
            "PLANE" => Some(unit(s.v("normal"))),
            "CYLINDER" => {
                let a = unit(s.v("axis"));
                let q = sub(p, s.v("pvec"));
                Some(unit(sub(q, mul(a, dot(q, a)))))
            }
            "SPHERE" => Some(unit(sub(p, s.v("centre")))),
            "TORUS" => {
                let a = unit(s.v("axis"));
                let q = sub(p, s.v("centre"));
                let rad = unit(sub(q, mul(a, dot(q, a))));
                let c = add(s.v("centre"), mul(rad, s.r("major_radius")));
                Some(unit(sub(p, c)))
            }
            "CONE" => {
                let a = unit(s.v("axis"));
                let q = sub(p, s.v("pvec"));
                let r = unit(sub(q, mul(a, dot(q, a))));
                let (ca, sa) = (s.r("cos_half_angle"), s.r("sin_half_angle"));
                Some(unit(sub(mul(r, ca), mul(a, sa))))
            }
            "B_SURFACE" => bsurface(self.p, s).ok().and_then(|b| surface_normal_near(&b, p, 12)),
            _ => None,
        }
    }

    fn body(&mut self, bn: &Node) -> Result<Vec<Body>, GeomError> {
        let btype = match bn.i("body_type") {
            1 => "solid",
            2 => "wire",
            3 => "sheet",
            _ => "general",
        };
        let colour = colour(self.p, bn);
        let mut out = Vec::new();
        let mut seen: HashSet<i64> = HashSet::new();
        let mut sheet_shells: Vec<Shell> = Vec::new();
        let (mut ri, mut guard) = (bn.p("region"), 0);
        while ri != 0 && guard < 100000 {
            let rn = self.node(ri, "missing region")?;
            guard += 1;
            let solid_region = rn.c("type") == 'S';
            if btype == "solid" && !solid_region {
                ri = rn.p("next");
                continue;
            }
            let mut shells: Vec<Shell> = Vec::new();
            let (mut si, mut g1) = (rn.p("shell"), 0);
            while si != 0 && g1 < 100000 {
                let snode = self.node(si, "missing shell")?;
                g1 += 1;
                let mut faces = Vec::new();
                for (chain, nxt) in [("face", "next"), ("front_face", "next_front")] {
                    let (mut fi, mut g2) = (snode.get(chain).map_or(0, F::ptr), 0);
                    while fi != 0 && g2 < 1_000_000 {
                        g2 += 1;
                        if seen.insert(fi) {
                            match self.face(fi) {
                                Ok(f) => faces.push(f),
                                Err(e) => {
                                    let id = self.p.get(fi).map_or(0, |n| n.i("node_id"));
                                    self.warn(format!("face {id} left out: GeomError: {}", e.0));
                                    if std::env::var_os("SW2SC_TRACE").is_some() {
                                        let mut chain = vec![];
                                        let mut sn = self.p.get(fi).and_then(|n| self.p.get(n.p("surface")));
                                        while let Some(n) = sn {
                                            chain.push(format!("{} {}", n.name, n.index));
                                            sn = if n.name == "OFFSET_SURF" { self.p.get(n.p("surface")) } else { None };
                                        }
                                        eprintln!("trace: face {id} left out, on {chain:?}");
                                    }
                                }
                            }
                        }
                        fi = self.node(fi, "missing face")?.p(nxt);
                    }
                }
                if !faces.is_empty() {
                    shells.push(Shell { faces, closed: btype == "solid" });
                }
                si = snode.p("next");
            }
            if btype == "solid" && !shells.is_empty() {
                for (outer, voids) in solids_of_region(shells) {
                    out.push(Body { kind: "solid".into(), outer: vec![outer], voids, name: String::new(), colour });
                }
            } else {
                sheet_shells.extend(shells);
            }
            ri = rn.p("next");
        }
        if !sheet_shells.is_empty() {
            out.push(Body { kind: if btype != "solid" { "sheet".into() } else { "solid".into() }, outer: sheet_shells, voids: vec![], name: String::new(), colour });
        }
        Ok(out)
    }

    pub fn bodies(&mut self) -> Vec<Body> {
        let mut out = Vec::new();
        for bn in self.p.of_type("BODY") {
            match self.body(bn) {
                Ok(b) => out.extend(b),
                Err(e) => self.warn(format!("body skipped: {}", e.0)),
            }
        }
        out
    }
}

fn shell_box(sh: &Shell) -> (V, V) {
    let pts: Vec<V> = sh.faces.iter().flat_map(|f| f.loops.iter().flat_map(|lp| lp.edges.iter().filter_map(|(e, _)| e.start.as_ref().map(|s| s.point)))).collect();
    if pts.is_empty() {
        return ([0.0; 3], [0.0; 3]);
    }
    let lo = [0, 1, 2].map(|i| pts.iter().map(|p| p[i]).fold(f64::INFINITY, f64::min));
    let hi = [0, 1, 2].map(|i| pts.iter().map(|p| p[i]).fold(f64::NEG_INFINITY, f64::max));
    (lo, hi)
}

fn shell_size(sh: &Shell) -> f64 {
    let (lo, hi) = shell_box(sh);
    dist(lo, hi)
}

/// 1 for a shell with its material inside, -1 for the wall of a hollow, 0 where it can't be told.
///
/// Loops run anticlockwise seen from outside the material. With every face drawn as cones from the
/// middle of its edges to its loops, the shell is closed still, and the sign of its volume tells.
fn shell_side(sh: &Shell) -> i8 {
    let mut volume = 0.0;
    for f in &sh.faces {
        let loops: Vec<Vec<V>> = f.loops.iter().map(|lp| {
            let mut pts = Vec::new();
            for (e, forward) in &lp.edges {
                let mut run = edge_samples(e, 8);
                if !*forward {
                    run.reverse();
                }
                run.pop();
                pts.extend(run);
            }
            pts
        }).collect();
        let count: usize = loops.iter().map(Vec::len).sum();
        if count == 0 {
            continue;
        }
        let tip = [0, 1, 2].map(|i| loops.iter().flatten().map(|p| p[i]).sum::<f64>() / count as f64);
        for pts in &loops {
            for (p, q) in pts.iter().zip(pts.iter().cycle().skip(1)) {
                volume += dot(tip, cross(*p, *q)) / 6.0;
            }
        }
    }
    let (lo, hi) = shell_box(sh);
    let least = 1e-3 * (hi[0] - lo[0]) * (hi[1] - lo[1]) * (hi[2] - lo[2]);
    if volume.abs() <= least { 0 } else if volume > 0.0 { 1 } else { -1 }
}

/// The solids a region's shells make, each with its hollows. Imported parts can hold separate
/// pieces as shells of one region: a shell with its material inside is a piece, not a hollow.
fn solids_of_region(mut shells: Vec<Shell>) -> Vec<(Shell, Vec<Shell>)> {
    shells.sort_by(|a, b| shell_size(b).total_cmp(&shell_size(a))); // stable, largest first
    if shells.len() == 1 || shell_side(&shells[0]) <= 0 {
        let rest = shells.split_off(1);
        return shells.into_iter().map(|outer| (outer, rest.clone())).collect();
    }
    let (pieces, hollows): (Vec<Shell>, Vec<Shell>) = shells.into_iter().partition(|sh| shell_side(sh) > 0);
    let mut solids: Vec<(Shell, Vec<Shell>)> = pieces.into_iter().map(|sh| (sh, Vec::new())).collect();
    for sh in hollows {
        let (lo, hi) = shell_box(&sh);
        // largest first, so the last is the closest round it
        let at = solids.iter().rposition(|(s, _)| {
            let (a, b) = shell_box(s);
            (0..3).all(|i| a[i] <= lo[i] && b[i] >= hi[i])
        }).unwrap_or(0);
        solids[at].1.push(sh);
    }
    solids
}

/// Cubic B-spline through points; round a smooth loop it has no ends (interpolate_ring).
fn interp(pts: &[V]) -> Result<Curve, GeomError> {
    let mut r = vec![pts[0]];
    r.extend(pts.windows(2).filter(|w| dist(w[0], w[1]) > 1e-12).map(|w| w[1]));
    let n = r.len();
    let as_points = |q: &[V]| q.iter().map(|p| p.to_vec()).collect::<Vec<_>>();
    if n > 8 && dist(r[0], r[n - 1]) < 1e-9 && dot(unit(sub(r[1], r[0])), unit(sub(r[n - 1], r[n - 2]))) > 0.9 {
        r[n - 1] = r[0];
        return Ok(nurbs::interpolate_ring(&as_points(&r), 3)?);
    }
    Ok(nurbs::interpolate(&as_points(pts), 3, None, true)?)
}

/// A clamped B-spline closed onto p: its end control points put there, where both ends lie
/// near it but not on it.
fn close_on(c: &Curve, p: V) -> Option<Curve> {
    let (lo, hi) = c.domain();
    let (a, b) = (v3(&c.at(lo)), v3(&c.at(hi)));
    let n = c.pts.len();
    let k = c.u.len();
    let clamped = n > c.p && c.u[..=c.p].iter().all(|t| *t == c.u[0]) && c.u[k - c.p - 1..].iter().all(|t| *t == c.u[k - 1]);
    let len: f64 = (0..32).map(|i| dist(v3(&c.at(lo + (hi - lo) * i as f64 / 32.0)), v3(&c.at(lo + (hi - lo) * (i + 1) as f64 / 32.0)))).sum();
    let tol = (0.01 * len).min(1e-4);
    if !clamped || dist(a, p) > tol || dist(b, p) > tol || (dist(a, p) < 1e-12 && dist(b, p) < 1e-12) {
        return None;
    }
    let mut c2 = c.clone();
    for i in [0, n - 1] {
        c2.pts[i][..3].copy_from_slice(&p);
    }
    Some(c2)
}

/// A surface's point, continued along its tangents past its domain.
fn at_ext(f: &SurfFn, du: (f64, f64), dv: (f64, f64), u: f64, v: f64) -> V {
    let (uc, vc) = (u.clamp(du.0, du.1), v.clamp(dv.0, dv.1));
    let q = f.at(uc, vc);
    if uc == u && vc == v {
        return q;
    }
    let (hu, hv) = ((du.1 - du.0) * 1e-6, (dv.1 - dv.0) * 1e-6);
    let (ua, ub) = ((uc - hu).max(du.0), (uc + hu).min(du.1));
    let (va, vb) = ((vc - hv).max(dv.0), (vc + hv).min(dv.1));
    let su = mul(sub(f.at(ub, vc), f.at(ua, vc)), 1.0 / (ub - ua));
    let sv = mul(sub(f.at(uc, vb), f.at(uc, va)), 1.0 / (vb - va));
    add(q, add(mul(su, u - uc), mul(sv, v - vc)))
}

fn torus_surface(center: V, axis: V, x_axis: V, major: f64, minor: f64) -> Result<Surface, GeomError> {
    let axis = unit(axis);
    let x = unit(sub(x_axis, mul(axis, dot(x_axis, axis))));
    let y = cross(axis, x);
    if norm(axis) < 0.5 || norm(x) < 0.5 || !major.is_finite() || !minor.is_finite() || minor <= 0.0 {
        return gerr("invalid torus frame or radii");
    }
    // A tube that crosses the axis makes an apple (major > 0) or a lemon (major < 0), and the
    // surface is that shape alone: the tube's arc from where it leaves the axis to where it is
    // back on it. Round the whole tube the other shape lies inside the one, and SolidCraft leaves
    // out faces on such a surface.
    let reach = (-major / minor).clamp(-1.0, 1.0).acos();
    let half = reach / 4.0;
    let mut arc = vec![(reach.cos(), -reach.sin(), 1.0)];
    for i in 0..4 {
        let (mid, end) = (-reach + (2 * i + 1) as f64 * half, -reach + (2 * i + 2) as f64 * half);
        arc.push((mid.cos() / half.cos(), mid.sin() / half.cos(), half.cos()));
        arc.push((end.cos(), end.sin(), 1.0));
    }
    // Quadratic rational quarter circles, joined at their tangent points.
    let circle = [(1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (-1.0, 1.0), (-1.0, 0.0),
                  (-1.0, -1.0), (0.0, -1.0), (1.0, -1.0), (1.0, 0.0)];
    let weights: Vec<f64> = (0..9).map(|i| if i % 2 == 0 { 1.0 } else { 0.5_f64.sqrt() }).collect();
    let knots = vec![0., 0., 0., 1., 1., 2., 2., 3., 3., 4., 4., 4.];
    let grid: Vec<Vec<V>> = circle.iter().map(|&(cu, su)| arc.iter().map(|&(cv, sv, _)| {
        add(center, add(mul(add(mul(x, cu), mul(y, su)), major + minor * cv), mul(axis, minor * sv)))
    }).collect()).collect();
    let w = weights.iter().map(|u| arc.iter().map(|v| u * v.2).collect()).collect();
    Ok(Surface::new(2, 2, knots.clone(), knots, grid, Some(w))?)
}

fn sample_surface(f: &SurfFn, du: (f64, f64), dv: (f64, f64), nu: usize, nv: usize) -> Result<Surface, GeomError> {
    let grid: Vec<Vec<V>> = (0..nu)
        .map(|i| (0..nv).map(|j| f.at(du.0 + (du.1 - du.0) * i as f64 / (nu - 1) as f64, dv.0 + (dv.1 - dv.0) * j as f64 / (nv - 1) as f64)).collect())
        .collect();
    Ok(nurbs::interpolate_grid(&grid, 3, false)?)
}

#[cfg(test)]
mod torus_surface_tests {
    use super::*;

    #[test]
    fn spindle_surface_is_exact_after_rotation_and_translation() {
        let (center, axis, x) = ([2., -3., 4.], [0., 1., 0.], [1., 0., 0.]);
        for major in [0.5, -0.5, 1.0] {
            let s = torus_surface(center, axis, x, major, 1.0).unwrap();
            for (u, v) in [(0., 0.), (0.37, 1.24), (1.1, 2.7), (3.9, 3.2), (4., 4.)] {
                let p = sub(s.at(u, v), center);
                let h = dot(p, axis);
                let r = (dot(p, p) - h * h).max(0.0).sqrt();
                let residual = |r: f64| (r - major).powi(2) + h * h - 1.0;
                // the apple or lemon alone: its points are the tube's on their own side of the axis
                assert!(residual(r).abs() < 1e-12);
            }
        }
    }
}

fn surface_normal_near(s: &Surface, p: V, n: usize) -> Option<V> {
    let ((u0, u1), (v0, v1)) = s.domain();
    let mut best: Option<(f64, f64, f64)> = None;
    for i in 0..=n {
        for j in 0..=n {
            let u = u0 + (u1 - u0) * i as f64 / n as f64;
            let v = v0 + (v1 - v0) * j as f64 / n as f64;
            let d = dist(s.at(u, v), p);
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, u, v));
            }
        }
    }
    let (_, u, v) = best?;
    let (hu, hv) = ((u1 - u0) * 1e-5, (v1 - v0) * 1e-5);
    let uu = u.max(u0 + hu).min(u1 - hu);
    let vv = v.max(v0 + hv).min(v1 - hv);
    Some(unit(cross(sub(s.at(uu + hu, vv), s.at(uu - hu, vv)), sub(s.at(uu, vv + hv), s.at(uu, vv - hv)))))
}

/// A ring edge's geometry, for placing its vertex: a circle (centre, normal, radius), or
/// points round it (the last the first again).
enum RingGeo {
    Circle(V, V, f64),
    Samples(Vec<V>),
}

/// A face's frame for the angles of ring vertices: its axis through o along a, a direction x
/// square to it that angles round the axis start from, and for a torus whose rings go round
/// its tube (tube), its major radius: angles are then round the tube.
#[derive(Clone, Copy)]
struct RingFrame {
    o: V,
    a: V,
    x: V,
    big: f64,
    tube: bool,
}

impl RingFrame {
    fn new(o: V, a: V, big: f64) -> Self {
        let t = if a[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        RingFrame { o, a, x: unit(sub(t, mul(a, dot(t, a)))), big, tube: false }
    }

    fn perp(&self, q: V) -> V {
        let d = sub(q, self.o);
        sub(d, mul(self.a, dot(d, self.a)))
    }

    /// The angle of q, round the axis or round the tube.
    fn angle(&self, q: V) -> f64 {
        let d = self.perp(q);
        if !self.tube {
            let y = cross(self.a, self.x);
            return dot(d, y).atan2(dot(d, self.x));
        }
        if norm(d) < 1e-12 {
            return 0.0;
        }
        let r = unit(d);
        // (the tube's centre circle lies in the plane through o square to the axis)
        let t = sub(q, add(self.o, mul(r, self.big)));
        dot(t, self.a).atan2(dot(t, r))
    }

    /// The point of a ring at angle th.
    fn at(&self, th: f64, ring: &RingGeo) -> Option<V> {
        match ring {
            RingGeo::Circle(c, n, r) => {
                let dir = if self.tube {
                    let rb = self.perp(*c);
                    if norm(rb) < 1e-12 {
                        return None;
                    }
                    add(mul(unit(rb), th.cos()), mul(self.a, th.sin()))
                } else {
                    add(mul(self.x, th.cos()), mul(cross(self.a, self.x), th.sin()))
                };
                let d = sub(dir, mul(*n, dot(dir, *n)));
                (norm(d) > 1e-12).then(|| add(*c, mul(unit(d), *r)))
            }
            RingGeo::Samples(s) => {
                // where the ring's angle passes th, between two of its points
                let g: Vec<f64> = s.iter().map(|q| (self.angle(*q) - th + PI).rem_euclid(2.0 * PI) - PI).collect();
                for i in 0..s.len().saturating_sub(1) {
                    let (g0, g1) = (g[i], g[i + 1]);
                    if (g0 <= 0.0) != (g1 <= 0.0) && (g1 - g0).abs() < PI {
                        let t = if g0 != g1 { g0 / (g0 - g1) } else { 0.0 };
                        return Some(add(s[i], mul(sub(s[i + 1], s[i]), t)));
                    }
                }
                s.iter().zip(&g).min_by(|x, y| x.1.abs().total_cmp(&y.1.abs())).map(|x| *x.0)
            }
        }
    }
}

/// The normal of a ring's plane.
fn ring_normal(g: &RingGeo) -> Option<V> {
    match g {
        RingGeo::Circle(_, n, _) => Some(*n),
        RingGeo::Samples(s) => {
            let k = s.len().checked_sub(1).filter(|k| *k >= 3)?;
            let c = mul(s[..k].iter().fold([0.0; 3], |acc, q| add(acc, *q)), 1.0 / k as f64);
            let n = (0..k).fold([0.0; 3], |acc, i| add(acc, cross(sub(s[i], c), sub(s[i + 1], c))));
            (norm(n) > 1e-18).then(|| unit(n))
        }
    }
}

/// Points round a ring (the last the first again).
fn ring_polyline(g: &RingGeo) -> Vec<V> {
    match g {
        RingGeo::Circle(c, n, r) => {
            let x = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
            let x = unit(sub(x, mul(*n, dot(x, *n))));
            let y = cross(*n, x);
            (0..=64).map(|i| {
                let t = 2.0 * PI * i as f64 / 64.0;
                add(*c, add(mul(x, r * t.cos()), mul(y, r * t.sin())))
            }).collect()
        }
        RingGeo::Samples(s) => s.clone(),
    }
}

/// How far p is from a polyline.
fn off_polyline(p: V, q: &[V]) -> f64 {
    q.windows(2).map(|w| {
        let d = sub(w[1], w[0]);
        let l = dot(d, d);
        let t = if l > 0.0 { (dot(sub(p, w[0]), d) / l).clamp(0.0, 1.0) } else { 0.0 };
        dist(p, add(w[0], mul(d, t)))
    }).fold(f64::INFINITY, f64::min)
}

fn curve_point(spec: &CurveSpec) -> V {
    match spec {
        CurveSpec::Line(p, _) => *p,
        CurveSpec::Circle(c, _, x, r) => add(*c, mul(*x, *r)),
        CurveSpec::Ellipse(c, _, x, a, _) => add(*c, mul(*x, *a)),
        CurveSpec::BSpline(c) => v3(&c.at(c.domain().0)),
    }
}

/// How many of the loops go round the surface of revolution about the axis through `base`
/// along `axis`: round the axis, or (when the profile is a circle about `centre`) round the
/// profile.
fn loops_round(loops: &[Loop], base: V, axis: V, centre: Option<V>) -> usize {
    let wrap = |a: f64| (a + PI).rem_euclid(2.0 * PI) - PI;
    let radial = |p: V| {
        let d = sub(p, base);
        sub(d, mul(axis, dot(d, axis)))
    };
    // a point's angle about the profile circle's centre, in its own half-plane through the axis
    let about = centre.map(|c| (dot(radial(c), radial(c)).sqrt(), dot(sub(c, base), axis)));
    loops
        .iter()
        .filter(|lp| {
            let mut pts = Vec::new();
            for (e, sense) in &lp.edges {
                let mut s = edge_samples(e, 17);
                if !*sense {
                    s.reverse();
                }
                pts.extend(s);
            }
            let (mut round_axis, mut round_profile) = (0.0, 0.0);
            for w in pts.windows(2) {
                let (a, b) = (radial(w[0]), radial(w[1]));
                if dot(a, a) < 1e-18 || dot(b, b) < 1e-18 {
                    continue;
                }
                round_axis += dot(cross(a, b), axis).atan2(dot(a, b));
                if let Some((rc, hc)) = about {
                    let ang = |p: V, r: V| (dot(sub(p, base), axis) - hc).atan2(dot(r, r).sqrt() - rc);
                    round_profile += wrap(ang(w[1], b) - ang(w[0], a));
                }
            }
            round_axis.abs() > PI || round_profile.abs() > PI
        })
        .count()
}

pub fn edge_samples(e: &Edge, k: usize) -> Vec<V> {
    let (s, t) = match (&e.start, &e.end) {
        (Some(a), Some(b)) => (a.point, b.point),
        _ => return vec![],
    };
    match &e.curve {
        CurveSpec::Line(..) => (0..k).map(|i| add(s, mul(sub(t, s), i as f64 / (k - 1) as f64))).collect(),
        CurveSpec::Circle(c, n, x, r) => arc_samples(*c, *n, *x, *r, *r, s, t, e.same_sense, k),
        CurveSpec::Ellipse(c, n, x, a, b) => arc_samples(*c, *n, *x, *a, *b, s, t, e.same_sense, k),
        CurveSpec::BSpline(c) => {
            let (u0, u1) = c.domain();
            let mut pts: Vec<V> = (0..k).map(|i| v3(&c.at(u0 + (u1 - u0) * i as f64 / (k - 1) as f64))).collect();
            if !e.same_sense {
                pts.reverse();
            }
            pts
        }
    }
}

const BLEND_BOUNDARY_TOL: f64 = 1e-6;

/// Keep the independently constructed surface when it already contains all four boundary edges
/// within 1 micron. A Coons patch is retained only when it lowers the measured maximum gap.
fn blend_boundary_surface(original: Surface, loops: &[Loop], source_surface: i64) -> Surface {
    if loops.len() != 1 || loops[0].edges.len() != 4 {
        return original;
    }
    let edge_points: Vec<Vec<V>> = loops[0]
        .edges
        .iter()
        .map(|(edge, forward)| {
            let mut points = edge_samples(edge, 129);
            if !forward {
                points.reverse();
            }
            points
        })
        .collect();
    if edge_points.iter().any(|edge| edge.len() != 129) {
        return original;
    }
    let original_gap = max_boundary_gap(&original, &edge_points);
    if original_gap <= BLEND_BOUNDARY_TOL {
        trace_blend_boundary(source_surface, original_gap, None, false);
        return original;
    }
    let Some(candidate) = coons_blend_surface(loops) else {
        trace_blend_boundary(source_surface, original_gap, None, false);
        return original;
    };
    let candidate_gap = max_boundary_gap(&candidate, &edge_points);
    let improved = boundary_candidate_is_better(original_gap, candidate_gap);
    trace_blend_boundary(source_surface, original_gap, Some(candidate_gap), improved);
    if improved { candidate } else { original }
}

fn boundary_candidate_is_better(original_gap: f64, candidate_gap: f64) -> bool {
    candidate_gap + 1e-12 < original_gap
}

fn trace_blend_boundary(source_surface: i64, original_gap: f64, candidate_gap: Option<f64>, applied: bool) {
    if std::env::var_os("SW2SC_TRACE_BLEND_BOUNDARY").is_some() {
        let candidate = candidate_gap.map_or_else(|| "not-built".to_string(), |gap| format!("{:.9}", gap * 1000.0));
        eprintln!("blend-boundary surface={source_surface} original_max_mm={:.9} candidate_max_mm={candidate} applied={applied}", original_gap * 1000.0);
    }
}

/// Maximum closest-surface distance for a set of oriented edge samples. The coarse search handles
/// differing surface and edge parameter ranges; local refinement resolves the 1-micron threshold.
fn max_boundary_gap(surface: &Surface, edges: &[Vec<V>]) -> f64 {
    let ((u0, u1), (v0, v1)) = surface.domain();
    if !u0.is_finite() || !u1.is_finite() || !v0.is_finite() || !v1.is_finite() || u0 == u1 || v0 == v1 {
        return f64::INFINITY;
    }
    let mut worst = 0.0f64;
    for edge in edges {
        for point in edge {
            let mut best = (f64::INFINITY, u0, v0);
            for i in 0..=16 {
                let u = u0 + (u1 - u0) * i as f64 / 16.0;
                for j in 0..=16 {
                    let v = v0 + (v1 - v0) * j as f64 / 16.0;
                    let gap = dist(surface.at(u, v), *point);
                    if gap < best.0 { best = (gap, u, v); }
                }
            }
            let (mut du, mut dv) = ((u1 - u0).abs() / 16.0, (v1 - v0).abs() / 16.0);
            for _ in 0..14 {
                let old = best;
                for i in -2..=2 {
                    let u = (old.1 + i as f64 * du).clamp(u0.min(u1), u0.max(u1));
                    for j in -2..=2 {
                        let v = (old.2 + j as f64 * dv).clamp(v0.min(v1), v0.max(v1));
                        let gap = dist(surface.at(u, v), *point);
                        if gap < best.0 { best = (gap, u, v); }
                    }
                }
                du *= 0.5;
                dv *= 0.5;
            }
            worst = worst.max(best.0);
        }
    }
    worst
}

/// Coons patch from the four oriented boundary curves, evaluated only after the original failed
/// its gap test.
fn coons_blend_surface(loops: &[Loop]) -> Option<Surface> {
    if loops.len() != 1 || loops[0].edges.len() != 4 { return None; }
    const N: usize = 65;
    let edges: Vec<Vec<V>> = loops[0].edges.iter().map(|(edge, forward)| {
        let mut points = edge_samples(edge, N);
        if !forward { points.reverse(); }
        points
    }).collect();
    if edges.iter().any(|edge| edge.len() != N) { return None; }
    let mut corners = [[0.0; 3]; 4];
    let joins = [(0, 0, 3, N - 1), (0, N - 1, 1, 0), (1, N - 1, 2, 0), (2, N - 1, 3, 0)];
    for (i, &(a, ai, b, bi)) in joins.iter().enumerate() {
        let (pa, pb) = (edges[a][ai], edges[b][bi]);
        if dist(pa, pb) > 1e-4 { return None; }
        corners[i] = mul(add(pa, pb), 0.5);
    }
    let [p00, p10, p11, p01] = corners;
    let (mut c0, mut d1) = (edges[0].clone(), edges[1].clone());
    let (mut c1, mut d0) = (edges[2].iter().rev().copied().collect::<Vec<_>>(), edges[3].iter().rev().copied().collect::<Vec<_>>());
    c0[0] = p00; c0[N - 1] = p10;
    d1[0] = p10; d1[N - 1] = p11;
    c1[0] = p01; c1[N - 1] = p11;
    d0[0] = p00; d0[N - 1] = p01;
    let sample = |points: &[V], t: f64| {
        let at = t.clamp(0.0, 1.0) * (points.len() - 1) as f64;
        let i = (at.floor() as usize).min(points.len() - 2);
        add(points[i], mul(sub(points[i + 1], points[i]), at - i as f64))
    };
    let grid: Vec<Vec<V>> = (0..N).map(|i| {
        let u = i as f64 / (N - 1) as f64;
        (0..N).map(|j| {
            let v = j as f64 / (N - 1) as f64;
            let ruled = add(add(mul(sample(&c0, u), 1.0 - v), mul(sample(&c1, u), v)), add(mul(sample(&d0, v), 1.0 - u), mul(sample(&d1, v), u)));
            let bilinear = add(add(mul(p00, (1.0 - u) * (1.0 - v)), mul(p10, u * (1.0 - v))), add(mul(p11, u * v), mul(p01, (1.0 - u) * v)));
            sub(ruled, bilinear)
        }).collect()
    }).collect();
    nurbs::interpolate_grid(&grid, 3, false).ok()
}

/// The one loop of a band of a surface of revolution whose profile is a closed spline, bounded by
/// two of its meridians (part of a ring): the two loops joined by an arc about the axis, used
/// there and back. SolidCraft takes no loop that goes round such a profile by itself.
fn seam_band(surface: &SurfSpec, same_sense: bool, loops: &[Loop]) -> Option<Loop> {
    let SurfSpec::Revolution(profile, o, a) = surface else { return None };
    let CurveSpec::BSpline(c) = profile.as_ref() else { return None };
    let (u0, u1) = c.domain();
    let prof: Vec<V> = (0..=2000).map(|i| v3(&c.at(u0 + (u1 - u0) * i as f64 / 2000.0))).collect();
    let length = |p: &[V]| p.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>();
    let whole = length(&prof);
    let [first, second] = loops else { return None };
    if dist(prof[0], prof[2000]) > 1e-6 * whole || first.edges.is_empty() || second.edges.is_empty() {
        return None;
    }
    let a = unit(*a);
    // a point's height along the axis, and its way and distance out from it
    let about = |p: V| {
        let d = sub(p, *o);
        let h = dot(d, a);
        let out = sub(d, mul(a, h));
        (h, unit(out), norm(out))
    };
    let along = |(e, forward): &(Rc<Edge>, bool)| {
        let mut p = edge_samples(e, 65);
        if !*forward {
            p.reverse();
        }
        p
    };
    for l in [first, second] {
        let pts: Vec<V> = l.edges.iter().flat_map(&along).collect();
        let way = about(*pts.first()?).1;
        let round: f64 = l.edges.iter().map(|e| length(&along(e))).sum();
        if (round - whole).abs() > 0.01 * whole || pts.iter().any(|p| dot(about(*p).1, way) < 1.0 - 1e-8) {
            return None;
        }
    }
    let from = |(e, forward): &(Rc<Edge>, bool)| if *forward { e.start.clone() } else { e.end.clone() };
    let (i, j, start, end) = first.edges.iter().enumerate().find_map(|(i, e)| {
        let v = from(e)?;
        let (h, _, rho) = about(v.point);
        second.edges.iter().enumerate().find_map(|(j, f)| {
            let w = from(f)?;
            let (k, _, r) = about(w.point);
            ((h - k).abs() < 1e-7 && (rho - r).abs() < 1e-7).then(|| (i, j, v.clone(), w.clone()))
        })
    })?;
    // the profile's direction at the start, turned to the start's meridian
    let (h, out, rho) = about(start.point);
    let meridian: Vec<(f64, f64)> = prof.iter().map(|p| (about(*p).0, about(*p).2)).collect();
    let at = (0..2000).min_by(|&x, &y| {
        let off = |i: usize| (meridian[i].0 - h).hypot(meridian[i].1 - rho);
        off(x).total_cmp(&off(y))
    })?;
    let (before, after) = (meridian[(at + 1999) % 2000], meridian[(at + 1) % 2000]);
    let tangent = add(mul(a, after.0 - before.0), mul(out, after.1 - before.1));
    let leaving = along(&first.edges[i]);
    // the face lies on the left of its loop seen from outside it: this way round the axis
    let turn = -dot(sub(leaving[1], leaving[0]), tangent).signum() * if same_sense { 1.0 } else { -1.0 };
    let normal = mul(a, turn);
    let there = about(end.point).1;
    if dot(out, there) > 1.0 - 1e-8 {
        return None;
    }
    let arc = CurveSpec::Circle(add(*o, mul(a, h)), normal, out, rho);
    let seam = Rc::new(Edge { id: new_id(), start: Some(start), end: Some(end), curve: arc, same_sense: true, approx: false, source: "seam".into() });
    let mut edges = first.edges.clone();
    edges.rotate_left(i);
    edges.push((seam.clone(), true));
    let mut back = second.edges.clone();
    back.rotate_left(j);
    edges.extend(back);
    edges.push((seam, false));
    Some(Loop { edges, vertex: None })
}

#[allow(clippy::too_many_arguments)]
fn arc_samples(c: V, n: V, x: V, a: f64, b: f64, s: V, t: V, same: bool, k: usize) -> Vec<V> {
    let y = cross(n, x);
    let ang = |p: V| {
        let q = sub(p, c);
        (dot(q, y) / b).atan2(dot(q, x) / a)
    };
    let (a0, mut a1) = (ang(s), ang(t));
    if same {
        if a1 <= a0 + 1e-12 {
            a1 += 2.0 * PI;
        }
    } else if a1 >= a0 - 1e-12 {
        a1 -= 2.0 * PI;
    }
    (0..k)
        .map(|i| {
            let t = a0 + (a1 - a0) * i as f64 / (k - 1) as f64;
            add(c, add(mul(x, a * t.cos()), mul(y, b * t.sin())))
        })
        .collect()
}

/// An edge may use only a piece of its B-curve: cut the curve to the piece between its vertices.
fn trim_to_edge(c: &Curve, start: V, end: V, same: bool) -> Curve {
    let (lo, hi) = c.domain();
    let tol = 1e-8;
    let (p_lo, p_hi) = (v3(&c.at(lo)), v3(&c.at(hi)));
    let (a, b) = if same { (start, end) } else { (end, start) };
    if dist(p_lo, a) < tol && dist(p_hi, b) < tol {
        return c.clone();
    }
    if dist(a, b) < tol {
        return c.clone(); // closed edge on the whole curve
    }
    let (mut ua, da) = c.closest(&a, 0);
    let (mut ub, db) = c.closest(&b, 0);
    if dist(p_lo, a) < tol {
        ua = lo;
    }
    if dist(p_hi, b) < tol {
        ub = hi;
    }
    if ub - ua <= 1e-12 * 1f64.max(hi - lo) || da.max(db) > 1e-5 {
        return c.clone();
    }
    c.sub(ua, ub).unwrap_or_else(|_| c.clone())
}

fn resample(pts: &[V], k: usize) -> Vec<V> {
    if pts.len() <= k {
        return pts.to_vec();
    }
    let step = (pts.len() - 1) as f64 / (k - 1) as f64;
    (0..k).map(|i| pts[py_round_half_even(i as f64 * step)]).collect()
}

/// The angle a polyline turns through from its first segment to its last, in radians.
fn turning(pts: &[V]) -> f64 {
    pts.windows(3).map(|w| dot(unit(sub(w[1], w[0])), unit(sub(w[2], w[1]))).clamp(-1.0, 1.0).acos()).filter(|a| a.is_finite()).sum()
}

/// A curve sampled at 64 steps, or finer where it turns so far between them (a helix of many
/// turns) that the samples would not tell its shape.
fn samples_along(at: impl Fn(f64) -> V, a: f64, b: f64) -> Vec<V> {
    let sample = |n: usize| -> Vec<V> { (0..=n).map(|i| at(a + (b - a) * i as f64 / n as f64)).collect() };
    // the sharpest bend at the point halfway along a step, which sees a whole turn in a step
    let bend = |n: usize, pts: &[V]| {
        pts.windows(2).enumerate().map(|(i, w)| {
            let m = at(a + (b - a) * (i as f64 + 0.5) / n as f64);
            dot(unit(sub(m, w[0])), unit(sub(w[1], m))).clamp(-1.0, 1.0).acos()
        }).filter(|x| x.is_finite()).fold(0.0, f64::max)
    };
    let mut n = 64;
    let mut pts = sample(n);
    if bend(n, &pts) <= 0.7 {
        return pts;
    }
    while n < 4096 && bend(n, &pts) > 0.125 {
        n *= 2;
        pts = sample(n);
    }
    pts
}

/// Python's `round(x)` (half to even).
fn py_round_half_even(x: f64) -> usize {
    let r = x.round();
    let r = if (x - x.trunc()).abs() == 0.5 && r % 2.0 != 0.0 { r - x.signum() } else { r };
    r as usize
}

fn extend_rows(rows: Vec<Vec<V>>, frac: f64) -> Vec<Vec<V>> {
    if rows.len() < 2 {
        return rows;
    }
    let n = (rows.len() - 1) as f64;
    let first: Vec<V> = rows[0].iter().zip(&rows[1]).map(|(a, b)| add(*a, mul(sub(*a, *b), frac * n))).collect();
    let last: Vec<V> = rows[rows.len() - 1].iter().zip(&rows[rows.len() - 2]).map(|(a, b)| add(*a, mul(sub(*a, *b), frac * n))).collect();
    let mut out = vec![first];
    out.extend(rows);
    out.push(last);
    out
}

/// Closest position on a polyline: (segment index + fraction, distance).
fn project_param(pts: &[V], q: V) -> (f64, f64) {
    let mut best = (0.0, f64::INFINITY);
    for i in 0..pts.len().saturating_sub(1) {
        let (a, b) = (pts[i], pts[i + 1]);
        let ab = sub(b, a);
        let l = dot(ab, ab);
        let t = if l == 0.0 { 0.0 } else { (dot(sub(q, a), ab) / l).clamp(0.0, 1.0) };
        let d = dist(add(a, mul(ab, t)), q);
        if d < best.1 {
            best = (i as f64 + t, d);
        }
    }
    best
}

/// Whether a loop of a face goes all the way round a closed spine. The samples alone cannot
/// tell: spread evenly over a ring, nine leave an eighth of it unseen beside the seam.
fn runs_round(spine: &[V], loops: &[Loop]) -> bool {
    let n = (spine.len() - 1) as f64;
    loops.iter().any(|lp| {
        let (mut turned, mut last) = (0.0, None);
        for (e, fwd) in &lp.edges {
            let mut pts = edge_samples(e, 9);
            if !fwd {
                pts.reverse();
            }
            for q in pts {
                let s = project_param(spine, q).0;
                if let Some(l) = last {
                    let step = (s - l as f64).rem_euclid(n);
                    turned += if step > n / 2.0 { step - n } else { step };
                }
                last = Some(s);
            }
        }
        turned.abs() > 0.5 * n
    })
}

fn at(pts: &[V], s: f64) -> V {
    let i = (s as usize).min(pts.len() - 2);
    let t = s - i as f64;
    add(pts[i], mul(sub(pts[i + 1], pts[i]), t))
}

/// B-spline through the part of a polyline (in curve direction) from start to end.
fn fit_between(pts: &[V], start: Option<V>, end: Option<V>) -> Result<Curve, GeomError> {
    if pts.len() < 2 {
        return gerr("curve chart with under two points");
    }
    let mut q: Vec<V> = match (start, end) {
        (Some(start), Some(end)) => {
            // A chart round a whole loop may end a little short of where it began (where two
            // surfaces touch, they are told apart there to microns only).
            let len: f64 = pts.windows(2).map(|w| dist(w[0], w[1])).sum();
            let closed = dist(pts[0], pts[pts.len() - 1]) < (0.001 * len).min(2e-5).max(1e-7);
            let (s0, _) = project_param(pts, start);
            let (s1, _) = project_param(pts, end);
            let sl = |a: usize, b: usize| -> Vec<V> { if a < b && a <= pts.len() { pts[a..b.min(pts.len())].to_vec() } else { vec![] } };
            if dist(start, end) < 1e-9 && closed {
                let i = s0 as usize;
                let lp = &pts[..pts.len() - 1];
                let mut q = vec![start];
                q.extend_from_slice(&lp[(i + 1).min(lp.len())..]);
                q.extend_from_slice(&lp[..(i + 1).min(lp.len())]);
                q.push(start);
                q
            } else if s1 > s0 {
                let mut q = vec![start];
                q.extend(sl(s0 as usize + 1, s1.ceil() as usize));
                q.push(end);
                q
            } else if closed {
                let mut q = vec![start];
                q.extend(sl(s0 as usize + 1, pts.len() - 1));
                q.extend(sl(0, s1.ceil() as usize));
                q.push(end);
                q
            } else {
                // edge runs against the polyline: reverse
                let rp: Vec<V> = pts.iter().rev().copied().collect();
                let n = (pts.len() - 1) as f64;
                let (r0, r1) = (n - s0, n - s1);
                let mut q = vec![start];
                let (a, b) = (r0 as usize + 1, r1.ceil() as usize);
                if a < b {
                    q.extend_from_slice(&rp[a.min(rp.len())..b.min(rp.len())]);
                }
                q.push(end);
                q
            }
        }
        _ => pts.to_vec(),
    };
    // (a vertex next to a sample, or a closed polyline started where it ends: two points almost
    // one at an end, which the interpolant swings out between; the inner one goes)
    q = drop_near(&q);
    // (a curve winding many times round, a long thread's, needs points for every turn)
    let cap = ((turning(&q) / 0.25) as usize).clamp(240, 2000);
    if q.len() > cap {
        q = resample(&q, cap);
    }
    if q.len() == 2 {
        let mid = add(q[0], mul(sub(q[1], q[0]), 0.5));
        q = vec![q[0], mid, q[1]];
    }
    interp(&q)
}

/// A bspline face with its surface grown by `mm` and its natural boundary as the loop (the
/// original boundary curves are lost, which is fine: a split tool only needs the surface). See
/// the Python `_extended_sheet_face`.
pub fn extended_sheet_face(f: &Face, mm: f64) -> Option<Face> {
    let SurfSpec::BSpline(s0) = &f.surface else { return None };
    let s = nurbs::extend_bsurface(s0, mm);
    let (nu, nv) = (s.g.len(), s.g[0].len());
    let poles = |pts: Vec<[f64; 3]>| -> Vec<Vec<f64>> { pts.into_iter().map(|p| p.to_vec()).collect() };
    let c0 = Curve::new(s.pv, s.v.clone(), poles((0..nv).map(|j| s.g[0][j]).collect()), None).ok()?;
    let c1 = Curve::new(s.pu, s.u.clone(), poles((0..nu).map(|i| s.g[i][nv - 1]).collect()), None).ok()?;
    let c2 = Curve::new(s.pv, s.v.clone(), poles((0..nv).map(|j| s.g[nu - 1][j]).collect()), None).ok()?;
    let c3 = Curve::new(s.pu, s.u.clone(), poles((0..nu).map(|i| s.g[i][0]).collect()), None).ok()?;
    let vx = |p: [f64; 3]| Rc::new(Vertex { id: new_id(), point: p });
    let (v00, v01) = (vx(s.g[0][0]), vx(s.g[0][nv - 1]));
    let (v11, v10) = (vx(s.g[nu - 1][nv - 1]), vx(s.g[nu - 1][0]));
    let edge = |a: &Rc<Vertex>, b: &Rc<Vertex>, c: Curve| {
        Rc::new(Edge { id: new_id(), start: Some(a.clone()), end: Some(b.clone()), curve: CurveSpec::BSpline(c), same_sense: true, approx: false, source: String::new() })
    };
    // counterclockwise about the normal (du x dv): v-start +u, u-end +v, v-end -u, u-start -v
    let loop0 = Loop {
        edges: vec![
            (edge(&v00, &v10, c3), true),
            (edge(&v10, &v11, c2), true),
            (edge(&v01, &v11, c1), false),
            (edge(&v00, &v01, c0), false),
        ],
        vertex: None,
    };
    Some(Face { surface: SurfSpec::BSpline(s), same_sense: f.same_sense, loops: vec![loop0], approx: true, source: f.source.clone(), colour: f.colour })
}

impl<'a> Converter<'a> {
    /// A surface cut's cutting sheet as one extended one-face sheet STEP per face, with a point
    /// on each (mm): the imprint ends exactly on the body's faces and a split's tool must reach
    /// past them, so each face's surface is grown (the first by 3 mm, the rest by 0.5). A merged
    /// single face would carry the patches' crease, which a split's boolean refuses. Python
    /// `geometry.cut_sheets`.
    pub fn cut_sheets(&mut self, face_ids: &[i64], name: &str) -> Vec<(String, [f64; 3])> {
        let mut out = Vec::new();
        for (k, &i) in face_ids.iter().enumerate() {
            let Ok(f) = self.face(i) else { return Vec::new() };
            let Some(ext) = extended_sheet_face(&f, if k == 0 { 3.0 } else { 0.5 }) else { return Vec::new() };
            let body = Body { kind: "sheet".into(), outer: vec![Shell { faces: vec![ext], closed: false }], voids: vec![], name: name.into(), colour: None };
            let txt = crate::step::write(&[body], name);
            let SurfSpec::BSpline(s) = &f.surface else { return Vec::new() };
            let dom = s.domain();
            let pt = s.at((dom.0 .0 + dom.0 .1) / 2.0, (dom.1 .0 + dom.1 .1) / 2.0);
            out.push((txt, [pt[0] * 1000.0, pt[1] * 1000.0, pt[2] * 1000.0]));
        }
        out
    }
}

/// The points without the second or the second to last where it lies within a thousandth of the
/// mean spacing of the end next to it (an end vertex on a sample, all but; a sample nearer than
/// that is still the curve's own, and inner samples close together stay).
fn drop_near(q: &[V]) -> Vec<V> {
    let n = q.len();
    if n < 4 {
        return q.to_vec();
    }
    let eps = 1e-3 * q.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>() / (n - 1) as f64;
    q.iter()
        .enumerate()
        .filter(|&(i, p)| !((i == 1 && dist(*p, q[0]) <= eps) || (i == n - 2 && dist(*p, q[n - 1]) <= eps)))
        .map(|(_, p)| *p)
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_helix_of_many_turns_is_sampled_and_fitted_turn_by_turn() {
        use std::f64::consts::TAU;
        let at = |s: f64| [0.005 * (55.0 * TAU * s).cos(), 0.005 * (55.0 * TAU * s).sin(), 0.08 * s];
        let pts = super::samples_along(at, 0.0, 1.0);
        let c = super::fit_between(&pts, Some(at(0.0)), Some(at(1.0))).unwrap();
        let (lo, hi) = c.domain();
        for i in 0..2000 {
            let q = super::v3(&c.at(lo + (hi - lo) * i as f64 / 2000.0));
            assert!((q[0].hypot(q[1]) - 0.005).abs() < 2e-6, "{i}: {q:?}");
        }
        // a curve of a turn or two keeps its 64 steps
        assert_eq!(super::samples_along(|s| at(s / 40.0), 0.0, 1.0).len(), 65);
    }

    use super::*;

    /// The shell of a box, its loops running anticlockwise seen from outside it, or clockwise.
    fn box_shell(lo: V, hi: V, hollow: bool) -> Shell {
        let at = |c: usize| Vertex { id: c, point: [0, 1, 2].map(|i| if c >> i & 1 == 1 { hi[i] } else { lo[i] }) };
        let quads = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
        let faces = quads.iter().map(|q| {
            let mut edges: Vec<_> = (0..4).map(|i| {
                let (a, b) = (at(q[i]), at(q[(i + 1) % 4]));
                let way = unit(sub(b.point, a.point));
                (Rc::new(Edge { id: 0, curve: CurveSpec::Line(a.point, way), start: Some(Rc::new(a)), end: Some(Rc::new(b)), same_sense: true, approx: false, source: String::new() }), !hollow)
            }).collect();
            if hollow {
                edges.reverse();
            }
            Face { surface: SurfSpec::Plane(at(q[0]).point, [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]), same_sense: true,
                loops: vec![Loop { edges, vertex: None }], source: String::new(), approx: false, colour: None }
        }).collect();
        Shell { faces, closed: true }
    }

    #[test]
    fn separate_pieces_of_a_region_are_solids_and_hollows_stay_hollows() {
        let body = box_shell([0.0; 3], [10.0; 3], false);
        let pin = box_shell([20.0, 0.0, 0.0], [24.0, 4.0, 4.0], false);
        let in_body = box_shell([1.0; 3], [2.0; 3], true);
        let in_pin = box_shell([21.0, 1.0, 1.0], [22.0, 2.0, 2.0], true);
        assert_eq!([&body, &pin, &in_body, &in_pin].map(shell_side), [1, 1, -1, -1]);
        let got = solids_of_region(vec![in_pin, pin, in_body, body]);
        let near: Vec<_> = got.iter().map(|(o, v)| (shell_box(o).0[0], v.iter().map(|s| shell_box(s).0[0]).collect::<Vec<_>>())).collect();
        assert_eq!(near, [(0.0, vec![1.0]), (20.0, vec![21.0])]);
    }

    #[test]
    fn a_closed_edge_started_at_its_polyline_end_has_no_hook() {
        // a circle sampled 64 times, its start a hair off the first sample: started there and
        // fitted, the curve keeps to the circle
        let pts: Vec<V> = (0..=64).map(|i| {
            let t = 2.0 * PI * i as f64 / 64.0;
            [10.0 * t.cos(), 10.0 * t.sin(), 0.0]
        }).collect();
        let t = -2.0 * PI * 1e-6;
        let v = [10.0 * t.cos(), 10.0 * t.sin(), 0.0];
        let c = fit_between(&pts, Some(v), Some(v)).unwrap();
        let (lo, hi) = c.domain();
        let worst = (0..=2000).map(|i| (norm(v3(&c.at(lo + (hi - lo) * i as f64 / 2000.0))) - 10.0).abs()).fold(0.0, f64::max);
        assert!(worst < 1e-3, "off the circle by {worst}");
    }

    fn ring(c: V, n: V, x: V, r: f64) -> Loop {
        let p = add(c, mul(x, r));
        let v = Rc::new(Vertex { id: new_id(), point: p });
        let e = Edge { id: new_id(), start: Some(v.clone()), end: Some(v), curve: CurveSpec::Circle(c, n, x, r), same_sense: true, approx: false, source: String::new() };
        Loop { edges: vec![(Rc::new(e), true)], vertex: None }
    }

    #[test]
    fn fitted_blend_surface_contains_its_four_boundary_curves() {
        let patch = |u: f64, v: f64| [u, v, 0.4 * u * (1.0 - u) + 0.25 * v * (1.0 - v) + 0.15 * u * v];
        let points = |f: &dyn Fn(f64) -> V| (0..=16).map(|i| f(i as f64 / 16.0)).collect::<Vec<_>>();
        let (p00, p10, p11, p01) = (patch(0.0, 0.0), patch(1.0, 0.0), patch(1.0, 1.0), patch(0.0, 1.0));
        let vertices = [p00, p10, p11, p01].map(|point| Rc::new(Vertex { id: new_id(), point }));
        let make_edge = |samples: Vec<V>, start: Rc<Vertex>, end: Rc<Vertex>| {
            Rc::new(Edge { id: new_id(), start: Some(start), end: Some(end), curve: CurveSpec::BSpline(interp(&samples).unwrap()), same_sense: true, approx: true, source: "synthetic blend boundary".into() })
        };
        let loop0 = Loop {
            edges: vec![
                (make_edge(points(&|t| patch(t, 0.0)), vertices[0].clone(), vertices[1].clone()), true),
                (make_edge(points(&|t| patch(1.0, t)), vertices[1].clone(), vertices[2].clone()), true),
                (make_edge(points(&|t| patch(1.0 - t, 1.0)), vertices[2].clone(), vertices[3].clone()), true),
                (make_edge(points(&|t| patch(0.0, 1.0 - t)), vertices[3].clone(), vertices[0].clone()), true),
            ],
            vertex: None,
        };
        let surface = coons_blend_surface(&[loop0.clone()]).unwrap();
        let ((u0, u1), (v0, v1)) = surface.domain();
        for (side, (edge, forward)) in loop0.edges.iter().enumerate() {
            let mut edge_points = edge_samples(edge, 33);
            if !forward { edge_points.reverse(); }
            let mut worst = 0.0f64;
            for p in edge_points {
                let mut best = (f64::INFINITY, 0.5f64);
                for i in 0..=512 {
                    let t = i as f64 / 512.0;
                    let q = match side {
                        0 => surface.at(u0 + (u1 - u0) * t, v0),
                        1 => surface.at(u1, v0 + (v1 - v0) * t),
                        2 => surface.at(u0 + (u1 - u0) * t, v1),
                        _ => surface.at(u0, v0 + (v1 - v0) * t),
                    };
                    let d = dist(q, p);
                    if d < best.0 { best = (d, t); }
                }
                let mut step = 1.0 / 512.0;
                for _ in 0..10 {
                    let old = best;
                    for offset in -2..=2 {
                        let t = (old.1 + offset as f64 * step).clamp(0.0, 1.0);
                        let q = match side {
                            0 => surface.at(u0 + (u1 - u0) * t, v0),
                            1 => surface.at(u1, v0 + (v1 - v0) * t),
                            2 => surface.at(u0 + (u1 - u0) * t, v1),
                            _ => surface.at(u0, v0 + (v1 - v0) * t),
                        };
                        let d = dist(q, p);
                        if d < best.0 { best = (d, t); }
                    }
                    step *= 0.5;
                }
                worst = worst.max(best.0);
            }
            assert!(worst < 1e-5, "boundary edge {side} is {worst} m from fitted surface");
        }
    }

    #[test]
    fn blend_boundary_replacement_is_conditional_and_improves_the_fit() {
        let corners = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
        let vertices = corners.map(|point| Rc::new(Vertex { id: new_id(), point }));
        let edges = [
            (0, 1, CurveSpec::Line(corners[0], sub(corners[1], corners[0]))),
            (1, 2, CurveSpec::Line(corners[1], sub(corners[2], corners[1]))),
            (2, 3, CurveSpec::Line(corners[2], sub(corners[3], corners[2]))),
            (3, 0, CurveSpec::Line(corners[3], sub(corners[0], corners[3]))),
        ];
        let loop0 = Loop {
            edges: edges.into_iter().map(|(a, b, curve)| {
                (Rc::new(Edge { id: new_id(), start: Some(vertices[a].clone()), end: Some(vertices[b].clone()), curve, same_sense: true, approx: false, source: String::new() }), true)
            }).collect(),
            vertex: None,
        };
        let grid: Vec<Vec<V>> = (0..=4).map(|i| (0..=4).map(|j| [i as f64 / 4.0, j as f64 / 4.0, 0.0]).collect()).collect();
        let exact = nurbs::interpolate_grid(&grid, 3, false).unwrap();
        let kept = blend_boundary_surface(exact.clone(), &[loop0.clone()], 0);
        assert_eq!(kept.g, exact.g, "a surface already on its boundary must be retained");

        let mut offset = exact;
        for row in &mut offset.g {
            for point in row { point[2] += 0.001; }
        }
        let edge_points: Vec<Vec<V>> = loop0.edges.iter().map(|(edge, forward)| {
            let mut points = edge_samples(edge, 129);
            if !forward { points.reverse(); }
            points
        }).collect();
        let before = max_boundary_gap(&offset, &edge_points);
        let repaired = blend_boundary_surface(offset, &[loop0], 0);
        let after = max_boundary_gap(&repaired, &edge_points);
        assert!(before > BLEND_BOUNDARY_TOL, "synthetic miss was only {before} m");
        assert!(boundary_candidate_is_better(before, after), "candidate did not improve edge gap: {before} to {after} m");
        assert!(!boundary_candidate_is_better(before, before * 2.0), "a worse candidate must be rejected");
        assert!(after < BLEND_BOUNDARY_TOL, "repaired boundary gap remains {after} m");
    }

    #[test]
    fn loops_round_a_torus() {
        // a torus about the z axis, tube centre 6 from it, tube radius 2 (profile circle about (6,0,0))
        let (o, z) = ([0.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        let centre = Some([6.0, 0.0, 0.0]);
        let outer = ring(o, z, [1.0, 0.0, 0.0], 8.0);
        let bottom = ring([0.0, 0.0, -2.0], z, [1.0, 0.0, 0.0], 6.0);
        let meridian = ring([6.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0], 2.0);
        let small = ring([8.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 0.5);
        assert_eq!(loops_round(&[outer.clone(), bottom], o, z, centre), 2);
        assert_eq!(loops_round(&[outer, meridian.clone()], o, z, centre), 2);
        assert_eq!(loops_round(&[meridian.clone()], o, z, None), 0);
        assert_eq!(loops_round(&[meridian], o, z, centre), 1);
        assert_eq!(loops_round(&[small], o, z, centre), 0);
    }

    #[test]
    fn a_ring_is_seen_wherever_its_vertex_is() {
        // nine samples of a closed edge leave an eighth of the ring unseen
        let spine: Vec<V> = (0..=64).map(|i| 2.0 * PI * (i % 64) as f64 / 64.0).map(|t| [12.0 * t.cos(), 12.0 * t.sin(), 0.0]).collect();
        let (o, z) = ([0.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        for start in [0.0f64, 0.3, PI / 8.0, 3.0] {
            assert!(runs_round(&spine, &[ring(o, z, [start.cos(), start.sin(), 0.0], 10.0)]), "vertex at {start}");
        }
        for at in [[12.0, 0.0, 0.0], [0.0, -12.0, 0.0]] {
            assert!(!runs_round(&spine, &[ring(at, z, [1.0, 0.0, 0.0], 1.0)]), "loop at {at:?}");
        }
    }

    #[test]
    fn a_foot_beside_a_periodic_surfaces_seam_goes_round_it() {
        // a tube: uniform cubic round it, linear along it
        let n = 24;
        let g: Vec<Vec<V>> = (0..n + 3).map(|i| 2.0 * PI * (i % n) as f64 / n as f64).map(|t| vec![[t.cos(), t.sin(), 0.0], [t.cos(), t.sin(), 1.0]]).collect();
        let mut s = Surface::new(3, 1, (0..n + 7).map(|i| i as f64 - 3.0).collect(), vec![0.0, 0.0, 1.0, 1.0], g, None).unwrap();
        s.periodic = [true, false];
        let s = s.clamped().unwrap();
        let (du, dv) = s.domain();
        let q = s.at(0.0, 0.5);
        let seam = q[1].atan2(q[0]);
        let part = Partition { modeller: String::new(), schema: String::new(), nodes: Default::default(), order: vec![], warnings: vec![] };
        let mut c = Converter::new(&part);
        c.surf_eval.insert(5, (Rc::new(SurfFn::B(s)), (Some(du), Some(dv))));
        for d in [-0.05f64, -1e-3, 0.0, 1e-3, 0.05] {
            let t = seam + d;
            let (_, _, q, _) = c.foot_uv(5, [1.2 * t.cos(), 1.2 * t.sin(), 0.5]).unwrap();
            assert!((q[1].atan2(q[0]) - t).abs() < 2e-4, "{d} beside the seam: {}", q[1].atan2(q[0]) - t);
        }
    }

    #[test]
    fn a_loop_with_a_corner_at_its_start_keeps_it() {
        let mut p: Vec<V> = (0..8).map(|i| [i as f64 / 8.0, 0.0, 0.0]).collect();
        p.extend((0..9).map(|i| [1.0 - i as f64 / 8.0, i as f64 / 8.0, 0.0]));
        p.extend((1..9).map(|i| [0.0, 1.0 - i as f64 / 8.0, 0.0]));
        let c = interp(&p).unwrap();
        let k = c.pts.len();
        assert!(c.pts[1][1].abs() < 0.02 && c.pts[k - 2][0].abs() < 0.02);
    }

    #[test]
    fn a_crossing_of_two_cylinders_lies_on_both_all_along() {
        // a cylinder of radius 2 mm along z through one of 5 mm along x, fitted through n points
        let (r, big) = (0.002, 0.005);
        let at = |t: f64| -> V { [r * t.cos(), r * t.sin(), (big * big - (r * t.sin()).powi(2)).sqrt()] };
        let cylinder = |index: i64, axis: V, x: V, radius: f64| {
            let f = [("pvec", F::V3([0.0; 3])), ("axis", F::V3(axis)), ("x_axis", F::V3(x)), ("radius", F::Real(radius))];
            (index, Node { ty: 51, name: "CYLINDER".into(), index, f: f.into_iter().map(|(k, v)| (k.to_string(), v)).collect() })
        };
        let nodes = [cylinder(1, [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], r), cylinder(2, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], big)];
        let part = Partition { modeller: String::new(), schema: String::new(), nodes: nodes.into_iter().collect(), order: vec![1, 2], warnings: vec![] };
        for n in [24, 40, 48] {
            let pts: Vec<V> = (0..=n).map(|i| at(2.0 * std::f64::consts::PI * (i % n) as f64 / n as f64)).collect();
            let c = Converter::new(&part).snap_to(On::Surfaces(1, 2), interp(&pts).unwrap(), Some(pts[0]), Some(pts[0]), None);
            let (lo, hi) = c.domain();
            let worst = (0..=3001).map(|i| v3(&c.at(lo + (hi - lo) * i as f64 / 3001.0)))
                .map(|p| (p[0].hypot(p[1]) - r).abs().max((p[1].hypot(p[2]) - big).abs())).fold(0.0, f64::max);
            assert!(worst < 2e-9, "{n} points: {worst:.2e}");
        }
    }

    #[test]
    fn a_point_of_a_grazing_line_stays_there() {
        // two cylinders along z that meet along the line x = 0.01, y = 0 at a small angle or a large one
        let meet = |angle: f64, q: V| {
            let cylinder = |index: i64, c: V| {
                let f = [("pvec", F::V3(c)), ("axis", F::V3([0.0, 0.0, 1.0])), ("x_axis", F::V3([1.0, 0.0, 0.0])), ("radius", F::Real(0.01))];
                (index, Node { ty: 51, name: "CYLINDER".into(), index, f: f.into_iter().map(|(k, v)| (k.to_string(), v)).collect() })
            };
            let nodes = [cylinder(1, [0.0; 3]), cylinder(2, [0.01 - 0.01 * angle.cos(), -0.01 * angle.sin(), 0.0])];
            let part = Partition { modeller: String::new(), schema: String::new(), nodes: nodes.into_iter().collect(), order: vec![1, 2], warnings: vec![] };
            let mut c = Converter::new(&part);
            (c.meeting_point(q, 1, 2).unwrap(), c.solve_two(q, 1, 0.0, 2, 0.0, 12).unwrap())
        };
        let q = [0.01, 2e-6, 0.003];
        let (kept, solved) = meet(0.0005, q);
        assert!(dist(kept, q) < 1e-9 && dist(solved, q) > 1e-6, "{kept:?} {solved:?}");
        // where they cross, a point goes onto the line
        assert!(dist(meet(0.5, [0.0101, 1e-4, 0.003]).0, [0.01, 0.0, 0.003]) < 1e-9);
    }

    #[test]
    fn an_edge_ending_where_a_loop_of_a_chart_almost_closes_takes_the_short_way() {
        // a circle charted round from angle 0 to a hair short of it, and its last quarter's edge
        let at = |t: f64| -> V { [0.01 * t.cos(), 0.01 * t.sin(), 0.0] };
        let pts: Vec<V> = (0..=64).map(|i| at((2.0 * PI - 4e-4) * i as f64 / 64.0)).collect();
        let c = fit_between(&pts, Some(at(1.5 * PI)), Some(pts[0])).unwrap();
        let (lo, hi) = c.domain();
        assert!((0..=32).all(|i| {
            let p = v3(&c.at(lo + (hi - lo) * i as f64 / 32.0));
            p[0] > -1e-6 && p[1] < 1e-6
        }));
    }

    #[test]
    fn a_quarter_of_a_ring_with_a_spline_profile_is_given_a_seam() {
        // a tube of radius 1 mm, 5 mm out from the z axis, cut at 0 and at 90 degrees
        let at = |way: f64, t: f64| -> V {
            let rho = 0.005 + 0.001 * t.cos();
            [rho * way.cos(), rho * way.sin(), 0.001 * t.sin()]
        };
        let ring = |way: f64| {
            let pts: Vec<Vec<f64>> = (0..=32).map(|i| at(way, 2.0 * PI * (i % 32) as f64 / 32.0).to_vec()).collect();
            nurbs::interpolate_ring(&pts, 3).unwrap()
        };
        let surface = SurfSpec::Revolution(Box::new(CurveSpec::BSpline(ring(0.0))), [0.0; 3], [0.0, 0.0, 1.0]);
        let meridian = |way: f64, forward: bool| {
            let v = Rc::new(Vertex { id: new_id(), point: at(way, 0.0) });
            let e = Edge { id: new_id(), start: Some(v.clone()), end: Some(v), curve: CurveSpec::BSpline(ring(way)), same_sense: true, approx: false, source: String::new() };
            Loop { edges: vec![(Rc::new(e), forward)], vertex: None }
        };
        // whichever way the loops go round, the seam turns to the side the face is on
        for (forward, turn) in [(false, 1.0), (true, -1.0)] {
            let one = seam_band(&surface, true, &[meridian(0.0, forward), meridian(0.5 * PI, !forward)]).unwrap();
            assert_eq!(one.edges.len(), 4);
            let (seam, there) = &one.edges[1];
            assert!(*there && !one.edges[3].1 && Rc::ptr_eq(seam, &one.edges[3].0));
            let CurveSpec::Circle(centre, normal, _, radius) = &seam.curve else { panic!("not an arc") };
            assert!(dist(*centre, [0.0; 3]) < 1e-12 && (radius - 0.006).abs() < 1e-12);
            assert!((normal[2] - turn).abs() < 1e-12, "{forward}: {normal:?}");
        }
    }

    #[test]
    fn a_sparse_chart_of_a_long_crossing_lies_on_both_surfaces() {
        // a 75 degree cone cut by a plane beside its axis, charted by three points far apart
        let (r, c, half) = (0.025, 0.03, 75f64.to_radians());
        // (a negative height: the branch on the other side)
        let at = |h: f64| -> V { [c, ((r + h.abs() * half.tan()).powi(2) - c * c).sqrt().copysign(h), h.abs()] };
        let node = |index: i64, name: &str, f: Vec<(&str, F)>| (index, Node { ty: 0, name: name.into(), index, f: f.into_iter().map(|(k, v)| (k.to_string(), v)).collect() });
        let nodes = [
            node(1, "CONE", vec![("pvec", F::V3([0.0; 3])), ("axis", F::V3([0.0, 0.0, 1.0])), ("x_axis", F::V3([1.0, 0.0, 0.0])), ("radius", F::Real(r)), ("sin_half_angle", F::Real(half.sin())), ("cos_half_angle", F::Real(half.cos()))]),
            node(2, "PLANE", vec![("pvec", F::V3([c, 0.0, 0.0])), ("normal", F::V3([1.0, 0.0, 0.0])), ("x_axis", F::V3([0.0, 1.0, 0.0]))]),
            node(3, "CHART", vec![("hvec", F::List([0.15, 0.002, -0.05].iter().map(|h| F::V3(at(*h))).collect()))]),
            node(4, "INTERSECTION", vec![("chart", F::Ptr(3)), ("surface", F::List(vec![F::Ptr(1), F::Ptr(2)]))]),
        ];
        let part = Partition { modeller: String::new(), schema: String::new(), nodes: nodes.into_iter().collect(), order: vec![1, 2, 3, 4], warnings: vec![] };
        let pts = Converter::new(&part).refined_chart(4);
        let worst = pts.iter().map(|p| (p[0] - c).abs().max(((p[0].hypot(p[1]) - r - p[2] * half.tan()) * half.cos()).abs())).fold(0.0, f64::max);
        assert!(pts.len() >= 33 && worst < 1e-8, "{} points: {worst:.2e}", pts.len());
    }
}
