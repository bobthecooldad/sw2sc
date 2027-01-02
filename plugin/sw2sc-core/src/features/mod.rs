//! The feature tree of a SolidWorks part, read from its feature stream (port of
//! `sw2sc/features.py`).
//!
//! Reads the saved configuration's `*-ResolvedFeatures` stream with the object numbering of
//! `archive` and returns the features in order: sketches (points, lines, arcs, circles and the plane they are on),
//! extrudes, revolves, fillets, chamfers, holes, mirrors, patterns, threads, domes, sweeps,
//! shells, and every other feature as a TBD entry with its name, so it keeps its place in the
//! tree. Only what has been checked is decoded. Lengths come out in millimetres, positions in the
//! part's model space.

pub mod endrefs;
pub mod combines;
mod patterns;
pub mod extrudeends;
pub mod planes;
pub mod read;
pub mod regions;
mod blocks;
mod lofts;
pub mod ribs;
pub mod sketch;
pub mod sketch_text;
pub mod splines;
mod sources;
pub mod spatial;
pub mod written_faces;


use indexmap::IndexMap;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The part's features in order, each extrusion with the direction its file records.
pub fn read(sw: &crate::swfile::SwFile) -> Option<Vec<Feature>> {
    let mut feats = read::read(sw)?;
    extrudeends::annotate(sw, &mut feats);
    Some(feats)
}

pub const STREAM: &str = "Contents/Config-0-ResolvedFeatures";

/// The name of the feature-tree stream: `Contents/Config-0-ResolvedFeatures`, or else the part's
/// saved Toolbox configuration when its information property names one, or the part's only
/// `Contents/Config-N-ResolvedFeatures` (a part whose one configuration carries another number:
/// `Config-228` in a user's part from an issue). With several and no saved configuration name,
/// which one is the tree isn't known here: None. Python `feature_stream`.
pub fn feature_stream(sw: &crate::swfile::SwFile) -> Option<String> {
    if sw.streams.contains_key(STREAM) {
        return Some(STREAM.to_string());
    }
    if let Some(name) = toolbox_feature_stream(sw) {
        return Some(name);
    }
    let names: Vec<&String> = sw
        .streams
        .keys()
        .filter(|n| {
            n.strip_prefix("Contents/Config-")
                .and_then(|r| r.strip_suffix("-ResolvedFeatures"))
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit()))
        })
        .collect();
    if names.len() == 1 { Some(names[0].clone()) } else { None }
}

fn toolbox_feature_stream(sw: &crate::swfile::SwFile) -> Option<String> {
    let info = sw.xml("docProps/ISolidWorksInformation.xml")?;
    if property_text(&info, "IsToolboxPart")?.trim() != "1" {
        return None;
    }
    let active_name = property_text(&info, "SW-Configuration Name")?;
    let keywords = sw.xml("swXmlContents/KeyWords")?;
    let configuration = regex::Regex::new(r"(?is)<Configuration\b[^>]*>").ok()?;
    let mut ids = Vec::new();
    for tag in configuration.find_iter(&keywords) {
        let tag = tag.as_str();
        let id = xml_attribute(tag, "id")?;
        let name = xml_attribute(tag, "Name")?;
        if name == active_name {
            ids.push(id);
        }
    }
    if ids.len() != 1 {
        return None;
    }
    let stream = format!("Contents/Config-{}-ResolvedFeatures", ids[0]);
    sw.streams.contains_key(&stream).then_some(stream)
}

fn property_text(xml: &str, name: &str) -> Option<String> {
    let property = regex::Regex::new(r"(?is)<property\b(?P<attrs>[^>]*)>(?P<body>.*?)</property>").ok()?;
    let value = regex::Regex::new(r"(?is)<vt:(?:i4|lpstr)>(.*?)</vt:(?:i4|lpstr)>").ok()?;
    for item in property.captures_iter(xml) {
        if xml_attribute(item.name("attrs")?.as_str(), "name").as_deref() == Some(name) {
            return Some(read::unescape(value.captures(item.name("body")?.as_str())?.get(1)?.as_str()).trim().to_owned());
        }
    }
    None
}

fn xml_attribute(tag: &str, name: &str) -> Option<String> {
    let attribute = regex::Regex::new(&format!(r#"(?i)(?:^|\s){}\s*=\s*"([^"]*)""#, regex::escape(name))).ok()?;
    Some(read::unescape(attribute.captures(tag)?.get(1)?.as_str()))
}
pub const SKETCH: &str = "moProfileFeature_c";
pub const BOSS: &str = "moExtrusion_c";
pub const REVOLVE: &str = "moRevolution_c";
pub const REVCUT: &str = "moRevCut_c";
pub const FILLET: &str = "Fillet_c";
pub const CHAMFER: &str = "Chamfer_c";
pub const HOLE: &str = "moHoleWzd_c";
pub const MIRRORS: [&str; 2] = ["moMirrorPattern_c", "moMirrorSolid_c"];
pub const GUSSET: &str = "moGusset_c";
pub const THREAD: &str = "moSweepThread_c";
pub const CUT: &str = "moICE_c";
/// Sheet metal: the part's sheet metal settings (thickness, bend radius, K-factor) and its first
/// flange, made from an open contour or a closed outline.
pub const SHEET_RULE: &str = "moTemplateSheetMetal_c";
pub const SHEET_BASE: &str = "moSMBaseFlange_c";
/// An edge flange: a flange bent up from an edge of the sheet.
pub const SHEET_EDGE: &str = "moEdgeFlange_c";
/// Break corner: the sheet's corners rounded or chamfered through its thickness.
pub const SHEET_CORNER: &str = "moBreakCornerFeat_c";
/// Sheet metal records that make no solid of their own: the bends a flange makes at its sketch's
/// corners (listed under it), the flat pattern and its folders, a gauge table. Sketches straight
/// after the flat pattern records (bend lines, the bounding box) are the flat pattern's too.
/// (`moPerBodySheetMetalDataNew_c`: a sheet metal body's settings, listed after the others as
/// `moSheetMetal_c` is)
pub const SHEET_ABSORBED: [&str; 8] = [
    "moSketchBend_c", "moOneBend_c", "moSheetMetal_c", "moFlatPattern_c", "moTemplateFlatPattern_c", "moUiBend_c",
    "moSMEnvTableFeat_c", "moPerBodySheetMetalDataNew_c",
];
/// Of those, the ones whose following sketches belong to the flat pattern.
pub const SHEET_FLAT: [&str; 4] = ["moSheetMetal_c", "moFlatPattern_c", "moTemplateFlatPattern_c", "moUiBend_c"];
/// A body (or surface) imported, or a mirror of another part file: no tree in this file.
pub const IMPORTED: [&str; 5] = ["moBaseBody_c", "moRefSurface_c", "moMirrorStock_c", "moMBimport_c", "moSplitBody_c"];

pub fn pattern_kind(cls: &str) -> Option<&'static str> {
    match cls {
        "moLPattern_c" => Some("linear"),
        "moCirPattern_c" => Some("circular"),
        "moCurvePattern_c" => Some("curve"),
        "moSketchPattern_c" => Some("sketch"),
        _ => None,
    }
}

/// A Hole Wizard hole's named parameters (SolidWorks' own names) -> what they are.
pub fn hole_param(name: &str) -> Option<&'static str> {
    Some(match name {
        "Hole Dia." | "Thru Hole Dia." | "Tap Drill Dia." | "Thru Tap Drill Dia." => "diameter",
        "Hole Depth" | "Thru Hole Depth" | "Tap Drill Depth" | "Thru Tap Drill Depth" => "depth",
        // a tapped hole with no drill diameter of its own lists this (the hole as drilled)
        "Thread Major Dia." => "thread_major",
        // names some files use (older Hole Wizard data, Portuguese files' holes)
        "Diameter" => "diameter",
        "Depth" => "depth",
        "C-Bore Diameter" => "cb_diameter",
        "C-Bore Depth" => "cb_depth",
        "C-Sink Diameter" => "cs_diameter",
        "C-Sink Angle" => "cs_angle",
        // German
        "Bohrerdurchmesser" => "diameter",
        "Bohrungstiefe" => "depth",
        "Senkdurchmesser" => "cs_diameter",
        "Senkwinkel" => "cs_angle",
        "Spitzenwinkel" => "tip_angle",
        // Polish
        "Średnica otworu gwintowanego na wylot" => "diameter",
        "Głębokość otworu gwintowanego na wylot" => "depth",
        "C'Sink Dia." | "Near C'Sink Dia." => "cs_diameter",
        "C'Sink Angle" | "Near C'Sink Angle" => "cs_angle",
        "C'Bore Dia." => "cb_diameter",
        "C'Bore Depth" => "cb_depth",
        "Drill Angle" => "tip_angle",
        // French
        "Diamètre du perçage" | "Diamètre du perçage jusqu'au prochain" => "diameter",
        "Profondeur du perçage" | "Profondeur du perçage jusqu'au prochain" => "depth",
        "Diamètre du fraisage entrant" => "cs_diameter",
        "Angle du fraisage entrant" => "cs_angle",
        "Diamètre du lamage" => "cb_diameter",
        "Profondeur du lamage" => "cb_depth",
        "Angle de pointe" => "tip_angle",
        _ => return None,
    })
}

/// Named records that are not features: folders, parameters, dimensions, handles and helper
/// data. Every other named record is a feature, so a feature of a kind not converted yet still
/// keeps its place in the tree as TBD instead of being skipped.
const NOT_FEATURES: [&str; 13] = [
    "moDimTolerance_c", "moAttributeDef_c", "moAttribute_c",
    "moDetailCabinet_c", "moFavoriteHandle_c", "moCompRefPlane_c", "moPointBackedUpData_c",
    "moOriginProfileFeature_c", "moPLine_c", "moVertexRef_c", "moIntegerParameter_c",
    "moScalerParameter_c", "moFoldUpDownSketchFolder_c",
];
const NOT_FEATURE_ENDS: [&str; 19] = [
    "Folder_c", "Parameter_c", "Dim", "Dim_c", "Handle", "Handle_c", "Data_c", "IdRep_c", "Options_c",
    "Region_c", "ValG", "ValG_c", "ValG2_c", "Radial_c", "Chain_c", "Ref_c", "Ref_w", "Spec_c", "IdRepN_c",
];

pub fn is_feature_class(cls: &str) -> bool {
    !(NOT_FEATURES.contains(&cls)
        || cls.starts_with("pre")
        || cls.starts_with("sg")
        || NOT_FEATURE_ENDS.iter().filter(|e| !e.is_empty()).any(|e| cls.ends_with(e)))
}

pub type V3 = [f64; 3];
/// A placement: rotation rows (x, y, normal) and translation (metres).
pub type Frame = ([V3; 3], V3);
pub const FRONT: [V3; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
/// SolidWorks' Front, Top and Right planes as sketch frames (x, y, normal).
pub const STANDARD_PLANES: [[V3; 3]; 3] = [FRONT, [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]], [[0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]]];
pub const TOL: f64 = 1e-9; // metres

/// A face a SolidWorks reference names: (side | end, feature id, entity number | 0/1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FaceRef {
    pub side: bool,
    pub fid: u32,
    pub v: u32,
}

impl FaceRef {
    pub fn kind(&self) -> &'static str {
        if self.side { "side" } else { "end" }
    }
}

pub type Edge = (FaceRef, FaceRef);

/// The sole nonconstruction line of a straight pattern path.
pub fn straight_pattern_line(sk: &Sketch) -> Option<((f64, f64), (f64, f64))> {
    if !sk.dropped.is_empty() || !sk.spatial_lines.is_empty() || !sk.ellipses.is_empty() || !sk.conics.is_empty() || !sk.splines.is_empty() {
        return None;
    }
    let curves = split_curve_ids(sk);
    if curves.len() != 1 || !curves[0].starts_with('l') { return None; }
    let index = curves[0][1..].parse::<usize>().ok()?.checked_sub(1)?;
    let &(a, c) = sk.lines.get(index)?;
    let (&p, &q) = (sk.points.get(&a)?, sk.points.get(&c)?);
    let length = (q.0 - p.0).hypot(q.1 - p.1);
    (length.is_finite() && length >= 1e-12).then_some((p, q))
}

pub fn straight_pattern_directions(sk: &Sketch, choice: usize) -> Vec<V3> {
    if sk.planes.is_empty() { return Vec::new(); }
    let Some((p, q)) = straight_pattern_line(sk) else { return Vec::new() };
    let frame = sk.planes[choice.min(sk.planes.len() - 1)].0.0;
    let (du, dv) = (q.0 - p.0, q.1 - p.1);
    let length = du.hypot(dv);
    if length < 1e-12 {
        return Vec::new();
    }
    let (du, dv) = (du / length, dv / length);
    let direction = [du * frame[0][0] + dv * frame[1][0], du * frame[0][1] + dv * frame[1][1], du * frame[0][2] + dv * frame[1][2]];
    vec![direction, direction.map(|v| -v)]
}

#[derive(Clone, Debug, Default)]
pub struct Sketch {
    /// The plane its own transform puts it on, tried only where no other way matches.
    pub kept_plane: Option<Frame>,
    pub name: String,
    pub offset: usize,
    /// One past the sketch's records (its feature boundary).
    pub end: usize,
    /// References of 8 bytes, not 12 (see `sketch::short_handles`).
    pub short_handles: bool,
    /// id -> (x, y) in metres, sketch plane, in the order read.
    pub points: IndexMap<u32, (f64, f64)>,
    /// Original record order, kept when contours remove points.
    pub point_order: Vec<u32>,
    /// (point id, point id)
    pub lines: Vec<(u32, u32)>,
    /// Model-space line handles of a 3D sketch, in metres.
    pub spatial_lines: Vec<spatial::SpatialLine>,
    /// A 3D sketch's own points: (point record position, model-space x, y, z), metres.
    pub spatial_points: Vec<(usize, [f64; 3])>,
    /// A 3D sketch's dimensions between them and the model's planes.
    pub spatial_dims: Vec<spatial::SpatialDim>,
    /// Points of the model a 3D sketch's dimensions are taken from.
    pub fixed_points: BTreeSet<u32>,
    /// Indices into lines of construction lines.
    pub construction: BTreeSet<usize>,
    /// Indices into arcs retained as dimension references.
    pub construction_arcs: BTreeSet<usize>,
    /// Indices into circles retained as dimension references.
    pub construction_circles: BTreeSet<usize>,
    /// Indices into circles stored twice with no face (see `regions::twice_circles`).
    pub twice_circles: BTreeSet<usize>,
    /// Indices into arcs of construction arcs.
    pub arc_construction: BTreeSet<usize>,
    /// Arc index -> the other centre it may have (x, y).
    pub alt_centres: IndexMap<usize, (f64, f64)>,
    /// Curves left out (a line with one end read): the note.
    pub dropped: Vec<String>,
    /// Point id -> the byte after its header's `80 BF`.
    pub point_flags: IndexMap<u32, u8>,
    /// Ids of the free points the user placed (what a hole is drilled at).
    pub placed_points: Vec<u32>,
    /// Point id -> how many circles and arcs have it as their centre.
    pub centre_of: IndexMap<u32, u16>,
    /// (kind, curve id) the file's region names.
    pub region: Vec<(String, u16)>,
    /// The segment numbers of the curves a chain record names, in order.
    pub chain: Vec<u32>,
    /// A profile's curves by segment number (see `regions::numbered_curves`).
    pub numbered: std::collections::BTreeMap<u32, String>,
    /// Those curves, for a sweep's path (see `regions::chain_curves`).
    pub chain_curves: Vec<String>,
    /// (start id, end id, centre id)
    pub arcs: Vec<(u32, u32, u32)>,
    /// Ordered point ids of interpolating cubic spline handles.
    pub splines: Vec<Vec<u32>>,
    /// Each spline's curve as stored.
    pub spline_curves: Vec<Option<splines::Curve>>,
    /// Indices into splines of construction splines.
    pub construction_splines: BTreeSet<usize>,
    /// (centre id, radius m)
    pub circles: Vec<(u32, f64)>,
    /// Point records used to describe the radius of a whole circle.
    pub circle_markers: HashSet<u32>,
    /// Whole ellipses: (centre id, id of the end of the major axis, minor radius m).
    pub ellipses: Vec<(u32, u32, f64)>,
    /// Conic pieces (a part of an ellipse): (start id, end id, apex id, rho), as SolidCraft keeps
    /// a trimmed ellipse; the ids from 20 000 000 are points of their own (no record holds them).
    pub conics: Vec<(u32, u32, u32, f64)>,
    /// Candidates: (frame, how).
    pub planes: Vec<(Frame, String)>,
    pub problems: Vec<String>,
    /// Lettering records and their saved contours.
    pub texts: Vec<sketch_text::Text>,
    /// A unique frame corroborated by the saved solid's text vertices.
    pub saved_text_plane: Option<Frame>,
    /// (line/arc, file curve id) -> SolidCraft curve id.
    pub curve_of: IndexMap<(String, u16), String>,
    /// (name, SolidWorks class, value m/rad, handles)
    pub dims: Vec<Dim>,
    /// Dimensions not written (meaning not decoded).
    pub dims_skipped: Vec<String>,
    /// (type, entity groups) as stored.
    pub relations: Vec<Relation>,
    pub relations_skipped: usize,
    pub relations_written: usize,
    pub raw_point_ids: Vec<Option<u32>>,
    /// The located point records kept only for relations and dimensions to resolve against: no
    /// curve was read through them (where the sketch lies is judged without them).
    pub raw_only: HashSet<u32>,
    pub srec_geom: HashMap<(String, u16), (u32, u32, Option<u32>)>,
    /// (first end, last end, on a model edge, construction) at each curve-record position; None for no line read.
    pub record_lines: Vec<Option<(u32, u32, bool, bool)>>,
    /// (centre, first end, on a model edge) of each circle or arc record; None for one not read.
    pub record_circles: Vec<Option<(u32, u32, bool)>>,
    /// Parameters that hold a whole number (copies in a pattern), by name.
    pub counts: IndexMap<String, u32>,
    /// SolidCraft sketch patterns written.
    pub patterns: Vec<serde_json::Value>,
    /// Dimensions as their last records measure exactly, by record positions.
    pub measured: Vec<Dim>,
    /// Ends of model edges its dimensions measure from.
    pub outside_points: HashSet<u32>,
    /// Points whose record refers to nothing outside the sketch.
    pub unattached: HashSet<u32>,
    pub srec_of: HashMap<(String, u16), String>,
    /// An external Point1@Origin declaration is present.
    pub origin_external: bool,
    /// Dimension names shown with MOD-DIAM.
    pub diameter_names: BTreeSet<String>,
    /// What SolidWorks shows for each dimension (KeyWords).
    pub shown: IndexMap<String, String>,
    /// The unit it shows lengths in, as mm.
    pub shown_unit: Option<f64>,
    /// The sketch's further offsets as its file places them: entry number, signed distance and
    /// a point on the source curve with the point of the offset one beside it (m).
    pub offset_entries: Vec<(u32, f64, [(f64, f64); 2])>,
    /// Model parameters its dimensions drive (filled by the design writer).
    pub params: Vec<serde_json::Value>,
    /// Offset loops: {loop, sources, param, value} (SolidCraft ids).
    pub offsets: Vec<serde_json::Value>,
    /// A later feature has taken its plane reference.
    pub used: bool,
    /// Which candidate plane the design uses.
    pub choice: usize,
    /// How far the dimensions' and relations' point handles are off the point ids beyond the
    /// usual one (handle 0 is point 1, the sketch origin): 1 where the ids start one later.
    pub handle_shift: u32,
    /// Arcs (indices into arcs) turned the long way round: an arc with no line along it at
    /// either end runs the shorter way, unless the search picks the other.
    pub long_arcs: BTreeSet<usize>,
    /// Arc index -> the end its record starts at, going anticlockwise.
    pub arc_starts: BTreeMap<usize, u32>,
    /// (start, end, centre) of arcs as their curve records say they are drawn anticlockwise:
    /// only the way the search tries first.
    pub arc_senses: BTreeSet<(u32, u32, u32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dim {
    pub name: String,
    pub cls: String,
    pub value: f64,
    pub handles: Vec<Handle>,
}

/// A dimension's or relation's handle: (class, curve or point id).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Handle {
    pub cls: String,
    pub id: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Relation {
    pub kind: u32,
    pub groups: Vec<Vec<Handle>>,
}

/// How a plane taken from the sketch's own transform is marked.
pub(crate) const SKETCH_TRANSFORM: &str = "the sketch's transform";

pub(crate) fn same_frame(a: &Frame, b: &Frame) -> bool {
    a.0.iter().zip(b.0.iter()).all(|(u, v)| u.iter().zip(v).all(|(p, q)| (p - q).abs() < 1e-9))
        && a.1.iter().zip(b.1.iter()).all(|(p, q)| (p - q).abs() < 1e-9)
}

impl Sketch {
    pub fn new(name: &str, offset: usize) -> Self {
        Sketch { name: name.into(), offset, ..Default::default() }
    }

    /// Recovery can name the sketch origin as point 0 without a point record.
    /// Preserve the file's point order for handle resolution.
    pub fn ensure_implicit_origin(&mut self) {
        let uses_origin = self.lines.iter().any(|&(a, b)| a == 0 || b == 0)
            || self.arcs.iter().any(|&(a, b, c)| a == 0 || b == 0 || c == 0)
            || self.circles.iter().any(|&(c, _)| c == 0)
            || self.splines.iter().any(|s| s.contains(&0));
        if uses_origin && !self.points.contains_key(&0) {
            if self.point_order.is_empty() {
                self.point_order.extend(self.points.keys().copied());
            }
            self.points.insert(0, (0.0, 0.0));
        }
    }

    /// The point a dimension's or relation's point handle names.
    pub fn handle_point(&self, h: u32) -> u32 {
        h + 1 + self.handle_shift
    }

    /// The sketch's origin among its points: the point handle 0 names, where it lies at the
    /// origin.
    pub fn origin_point(&self) -> Option<u32> {
        let pid = self.handle_point(0);
        self.points.get(&pid).filter(|(u, v)| u.abs() < 1e-12 && v.abs() < 1e-12).map(|_| pid)
    }

    pub fn add_plane(&mut self, plane: &Frame, how: &str, first: bool) {
        if self.planes.iter().any(|(p, _)| same_frame(p, plane)) {
            return;
        }
        let item = (*plane, how.to_string());
        if first {
            self.planes.insert(0, item);
        } else {
            self.planes.push(item);
        }
    }

    /// Candidates (a face whose axes aren't stored), added in order (reversed when `first`, so
    /// they end up in order at the front).
    pub fn add_planes(&mut self, planes: &[Frame], how: &str, first: bool) {
        if first {
            for p in planes.iter().rev() {
                self.add_plane(p, how, true);
            }
        } else {
            for p in planes {
                self.add_plane(p, how, false);
            }
        }
    }

    pub fn plane(&self) -> Option<Frame> {
        self.planes.get(self.choice).map(|p| p.0)
    }

    pub fn plane_how(&self) -> String {
        self.planes.get(self.choice).map_or_else(|| "no plane reference found".into(), |p| p.1.clone())
    }
}

/// A flat face of the part's solid: (a point on it, its normal, its vertices), mm.
pub type OwnFace = ([f64; 3], [f64; 3], Vec<[f64; 3]>);

#[derive(Clone, Debug, Default)]
pub struct Feature {
    /// sketch / boss / cut / revolve / revcut / surface_revolve / fillet / chamfer / hole / mirror / pattern /
    /// thread / dome / sweep / sweepcut / framemember / shell / draft / import / sheetrule / sheetbase / sheetconvert / sheettab / sheetedge / sheetcorner / sheetunfold / sheetrefold / absorbed / tbd
    pub kind: String,
    pub name: String,
    pub offset: usize,
    pub cls: String,
    pub sketch: Option<Sketch>,
    pub depth_mm: Option<f64>,
    /// Name of the sketch an extrude uses.
    pub profile: Option<String>,
    /// A solid or surface revolve's stored axis, as (the owning sketch feature id, its
    /// `sgLineHandle` id). The reference may name a line in the profile sketch or in another sketch.
    pub revolve_axis: Option<(u32, u16)>,
    /// A surface revolve's serialized surface-body id, used by a later surface thicken reference.
    pub surface_body_id: Option<u32>,
    /// The feature whose live surface body a surface thicken consumes, when the body reference is unique.
    pub surface_source: Option<String>,
    /// A surface thicken's one-sided thickness in mm, signed along the source surface normal.
    pub surface_thickness_mm: Option<f64>,
    /// A surface offset's signed distance in mm, read from its typed length parameter.
    pub surface_offset_mm: Option<f64>,
    /// A surface extension's one-sided distance in mm, read from its typed length parameter.
    pub surface_extend_mm: Option<f64>,
    /// The numbered profile curve whose face the surface offset selects.
    pub surface_face_curve: Option<String>,
    /// The numbered profile curves whose edges the surface offset selects.
    pub surface_edge_curves: Vec<String>,
    /// The numbered profile curves whose corresponding edges a surface extension pushes.
    pub surface_extend_edge_curves: Vec<String>,
    /// Contours this feature uses, confirmed by its saved faces.
    pub selected_loops: Option<Vec<Vec<String>>>,
    /// The parts of its sketch the record says it takes (see `regions`).
    pub regions: Option<Vec<regions::Region>>,
    /// The same where some of their curves (`?n`) are edges of the body the sketch lies on, with
    /// the sketch they are of (see `edge_regions`).
    pub edge_regions: Option<Box<(Sketch, Vec<regions::Region>)>>,
    /// The recorded box of each of those regions: its centre in model space and its diagonal, in metres.
    pub region_boxes: Vec<[f64; 4]>,
    /// Why a choice of regions in its record could not be used.
    pub regions_unread: String,
    /// The split uses a complete, explicitly referenced open chain of sketch lines.
    pub split_chain: bool,
    pub reason: String,
    /// A plane feature's placement.
    pub frame: Option<Frame>,
    /// Recorded feature bounding-box center in model millimetres, when present.
    pub bbox_center_mm: Option<V3>,
    /// An extrude with no distance in the file.
    pub through_all: bool,
    /// End type 6: the depth is the total distance about the sketch plane.
    pub mid_plane: bool,
    /// moEndSpec_c type, when read.
    pub end_type: Option<i32>,
    /// The end spec's direction flag: false the default side of the sketch, true the other one.
    pub reverse_direction: Option<bool>,
    /// An extrusion's recorded base point on its sketch's plane, and its depth vector (metres).
    pub depth_end: Option<(V3, V3)>,
    /// Where a thin extrude's wall thickness (D5) is measured from, and the vector across it.
    pub thin_end: Option<(V3, V3)>,
    /// Named plane, sketch point or body face used by an extrude end reference.
    pub end_plane: Option<Frame>,
    pub end_point: Option<(u32, u32)>,
    /// Where the sketch points it ends at lie in the model (metres).
    pub end_points: Vec<[f64; 3]>,
    pub end_face: Option<FaceRef>,
    /// Two length parameters whose signed depth echoes oppose and no end spec: the extrude
    /// reaches its per-side depths each way about the plane.
    pub both_ways: bool,
    /// A both-ways extrude's decoded sides: [(name, sign, mm)], the file's own per-direction
    /// depths. Empty unless `both_ways` is set. Mirrors sw2sc Feature.depth_sides_mm.
    pub depth_sides_mm: Vec<(String, i32, f64)>,
    /// An extrude's draft angles: its first direction's, then its second's (None: straight).
    /// Mirrors sw2sc Feature.draft_deg_sides.
    pub draft_deg_sides: Option<[Option<f64>; 2]>,
    /// A revolve's angle.
    pub angle_deg: f64,
    /// SolidWorks' id of the feature (what face references name).
    pub fid: u32,
    /// Hidden in every display state SolidWorks saved.
    pub hidden: bool,
    /// A fillet's radius, a chamfer's distance.
    pub radius_mm: Option<f64>,
    /// A fillet that replaces the face between its two edges; it has no size.
    pub full_round: bool,
    /// Named radii read from a variable fillet. The converter currently writes one radius per fillet.
    pub variable_radii_mm: Vec<(String, f64)>,
    /// The fillet's own face number for each decoded edge, in record order.
    pub variable_edge_ids: Vec<u32>,
    /// Repeated model-space points accompanying the named radii, in metres.
    pub variable_radius_points: Vec<(String, [f64; 3])>,
    /// Face id and its two ordered (dimension name, radius in mm, center in m) controls.
    /// Empty if the records do not establish a complete association.
    pub variable_edge_controls: Vec<(u32, Vec<(String, f64, [f64; 3])>)>,
    /// A chamfer's angle (None: its second distance is chamfer_mm2).
    pub chamfer_deg: Option<f64>,
    pub chamfer_mm2: Option<f64>,
    /// The second distance's dimension: D3, or D2.
    pub chamfer_dim2: &'static str,
    /// A hole's sizes (mm, degrees) by SolidCraft's names.
    pub hole: IndexMap<String, serde_json::Value>,
    /// A hole's placement points (metres) where they aren't on one plane.
    pub points3d: Vec<[f64; 3]>,
    /// A hole's 3D placement sketch where the plane of its points isn't read.
    pub placed3d: Option<spatial::SpatialSketch>,
    /// For each 3D placement point, its hole's axis in the solid, oriented into the material.
    pub hole_axes: Vec<([f64; 3], [f64; 3])>,
    /// A surface cut's: (sheet STEP, a point on it mm) per imprint face.
    pub sheets: Vec<(String, [f64; 3])>,
    /// An extrude whose name says the other kind (boss / cut): tried too.
    pub alt_kind: Option<String>,
    /// A boss that doesn't join the bodies it touches.
    pub own_body: bool,
    /// An extrude whose "From" is not its sketch's plane: 1 a surface, face or plane, 2 a vertex, 3 an offset.
    pub start_from: Option<u8>,
    /// The distance of an extrude's "From: Offset" (`start_from` 3).
    pub start_offset_mm: Option<f64>,
    /// A cut limited to some of the part's bodies: per body it names, the feature whose face
    /// names it. Empty: every body the cut reaches.
    pub scope: Vec<u32>,
    /// An extrude of a sketch with no curves of its own: a face of the body's outline (chosen in the rebuild).
    pub from_face: bool,
    /// A mirror's (or shell's) face.
    pub mirror_face: Option<FaceRef>,
    /// Planes its record names: frames.
    pub mirror_planes: Vec<Frame>,
    /// A thread's diameter, pitch, length (mm).
    pub thread: IndexMap<String, serde_json::Value>,
    /// A pattern's kind, counts, spacings (mm) or angle (deg).
    pub pattern: IndexMap<String, serde_json::Value>,
    /// The features a mirror or pattern copies, by name, where its record's list was read.
    pub sources: Vec<String>,
    /// A thin extrude's (or shell's) wall thickness; sheet metal's thickness.
    pub thin_mm: Option<f64>,
    /// Sheet metal's K-factor (its bend radius is `radius_mm`).
    pub k_factor: Option<f64>,
    /// Sheet metal's other thickness: the part's template where the sheet metal body states
    /// another (the body may have either).
    pub alt_thin_mm: Option<f64>,
    /// A dome's height.
    pub dome_mm: Option<f64>,
    /// The two ends of a rib's thickness in the model (mm).
    pub rib: Option<[[f64; 3]; 2]>,
    /// A rib whose record names no sketch read: it takes the one before it.
    pub rib_unnamed: bool,
    /// A rib drawn as separate lines, one wall each: their ids.
    pub rib_walls: Vec<String>,
    /// A combine's operation, "join" or "cut".
    pub combine: Option<&'static str>,
    /// The source's numbers of the bodies a combine takes, the main one first.
    pub combine_bodies: Vec<u32>,
    /// A sweep's path sketch (its profile sketch is `profile`).
    pub path: Option<String>,
    /// A structural member path line and its decoded built-in profile dimensions.
    pub frame_member: Option<FrameMemberData>,
    /// A loft's profile sketches, in the order it goes through them.
    pub sections: Vec<String>,
    /// A loft profile that is a face of the body instead of a sketch.
    pub section_face: Option<FaceRef>,
    /// The sketches a loft's guide curves are drawn in.
    pub guides: Vec<String>,
    /// A helical sweep's recorded pitch in mm and number of turns.
    pub helix: Option<(f64, f64)>,
    /// A sweep of a circle of this diameter (mm) along its path: no profile sketch is drawn.
    pub circle_mm: Option<f64>,
    /// A scale's factors (x, y, z).
    pub scale: Option<[f64; 3]>,
    /// A body move's translation (mm).
    pub translate: Option<[f64; 3]>,
    /// A body move's rotation rows (9 values).
    pub rotation: Option<[f64; 9]>,
    /// An import's body as imported (Parasolid), and as STEP once written.
    pub import_body: Option<Vec<u8>>,
    pub import_step: Option<String>,
    /// A fillet's edges.
    pub edges: Vec<Edge>,
    /// For each edge, the two faces at its ends (they border its faces).
    pub edge_ends: Vec<Edge>,
    /// Other explicitly grouped readings of the same selection, tried by the shape gate.
    pub edge_alternatives: Vec<(Vec<Edge>, Vec<Edge>)>,
    /// For each fillet / chamfer edge, the line its two flat faces meet on (point, unit direction;
    /// mm), from the part's face tags.
    pub edge_lines: Vec<Option<[[f64; 3]; 2]>>,
    /// A fillet's own faces in the part's solid, where all are cylinders: (point, axis, radius), mm.
    pub round_axes: Vec<([f64; 3], [f64; 3], f64)>,
    /// A chamfer's own flat faces in the part's solid, where any survive: what the search's edge
    /// choices are checked against (never a source of the edges).
    pub own_faces: Vec<OwnFace>,
    /// A draft's angle (degrees).
    pub draft_deg: Option<f64>,
    /// Earlier side source id, side count, and neutral-end source id.
    pub draft_selection: Option<(u32, usize, u32)>,
    /// A draft read whole from its record.
    pub draft_record: Option<DraftRecord>,
    /// Source feature, face number, and whether it is an extrusion end.
    pub move_selection: Vec<(u32, u32, bool)>,
    /// A move face's distance (mm).
    pub move_mm: Option<f64>,
    /// The record names a line direction for a translation.
    pub move_translation: bool,
    /// A draft's / move face's: the part's own flat faces, (normal, point mm).
    pub final_planes: Vec<([f64; 3], [f64; 3])>,
    /// A sheet-metal rule's values: thickness, bend_radius (mm), k_factor.
    pub rule: Option<SheetRuleData>,
    /// A draft's faces to tilt (its neutral face is `mirror_face`).
    pub draft_faces: Vec<FaceRef>,
    /// A solid made sheet metal: its rip sketches, the sketches whose lines cut faces open.
    pub rips: Vec<String>,
    /// A solid made sheet metal whose bends' edges could not all be read (its bends found from
    /// its faces instead).
    pub bends_unread: bool,
}

/// A straight structural member expressed with SolidCraft's `frame.member` command.
/// Each command profile field holds its SolidWorks dimension name and measured millimetres.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameMemberData {
    pub line: String,
    pub point_handle: u16,
    pub profile_kind: String,
    pub angle_deg: f64,
    pub mirror: bool,
    pub dimensions: IndexMap<String, (String, f64)>,
    pub section_sketch: String,
    pub orientations: IndexMap<usize, FrameMemberOrientation>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameMemberOrientation {
    pub angle_deg: f64,
    pub swap_dimensions: bool,
    pub mirror: bool,
}

/// A sheet-metal rule's values (mm, unitless k-factor).
/// A neutral-plane draft as its record gives it, in model mm: a point on each drafted face, a
/// point of the neutral plane, the pull (each face's outward normal leans towards it by the
/// angle) and the feature each face came from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DraftRecord {
    pub points: Vec<[f64; 3]>,
    pub origin: [f64; 3],
    pub pull: [f64; 3],
    pub sources: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SheetRuleData {
    pub thickness: f64,
    pub bend_radius: f64,
    pub k_factor: f64,
}

impl Feature {
    pub fn new(kind: &str, name: &str, offset: usize, cls: &str) -> Self {
        Feature { kind: kind.into(), name: name.into(), offset, cls: cls.into(), angle_deg: 360.0, chamfer_dim2: "D3", ..Default::default() }
    }
}

// --- little readers ---------------------------------------------------------------------------
pub(crate) fn u16_at(b: &[u8], o: usize) -> u16 {
    crate::cfb::u16_at(b, o)
}

pub(crate) fn u32_at(b: &[u8], o: usize) -> u32 {
    crate::cfb::u32_at(b, o)
}

pub(crate) fn f64_at(b: &[u8], o: usize) -> f64 {
    b.get(o..o + 8).map_or(f64::NAN, |s| f64::from_le_bytes(s.try_into().unwrap()))
}

pub(crate) fn f64s<const N: usize>(b: &[u8], o: usize) -> [f64; N] {
    let mut v = [0.0; N];
    for (i, x) in v.iter_mut().enumerate() {
        *x = f64_at(b, o + 8 * i);
    }
    v
}

/// `b.find(needle, lo, hi)`: the first `needle` wholly inside `b[lo..hi]`.
pub(crate) fn find_in(b: &[u8], needle: &[u8], lo: usize, hi: usize) -> Option<usize> {
    let hi = hi.min(b.len());
    if lo >= hi {
        return None;
    }
    memchr::memmem::find(&b[lo..hi], needle).map(|i| i + lo)
}

/// Sketch curves that SolidCraft can use individually as split tools.
pub fn split_curve_ids(sk: &Sketch) -> Vec<String> {
    let mut ids = Vec::new();
    ids.extend((0..sk.lines.len()).filter(|i| !sk.construction.contains(i)).map(|i| format!("l{}", i + 1)));
    ids.extend((0..sk.arcs.len()).filter(|i| !sk.construction_arcs.contains(i) && !sk.arc_construction.contains(i)).map(|i| format!("a{}", i + 1)));
    ids.extend((0..sk.circles.len()).filter(|i| !sk.construction_circles.contains(i)).map(|i| format!("c{}", i + 1)));
    ids
}

pub fn single_split_curve(sk: &Sketch) -> bool {
    split_curve_ids(sk).len() == 1 && sk.spatial_lines.is_empty() && sk.ellipses.is_empty() && sk.conics.is_empty() && sk.splines.is_empty()
        && sk.dropped.is_empty() && sk.region.is_empty() && sk.chain.is_empty()
}

/// Return one open, non-self-intersecting chain of all nonconstruction sketch lines.
/// Ambiguous endpoints, branches, closed loops and missing geometry remain unresolved.
pub fn split_curve_chain(sk: &Sketch) -> Vec<String> {
    const EPS: f64 = 1e-9;
    if !sk.dropped.is_empty() || !sk.region.is_empty() || !sk.chain.is_empty() || !sk.spatial_lines.is_empty() || !sk.ellipses.is_empty() || !sk.conics.is_empty() || !sk.splines.is_empty()
        || (0..sk.arcs.len()).any(|i| !sk.construction_arcs.contains(&i) && !sk.arc_construction.contains(&i))
        || (0..sk.circles.len()).any(|i| !sk.construction_circles.contains(&i)) {
        return vec![];
    }
    let lines: Vec<_> = sk.lines.iter().enumerate().filter(|(i, _)| !sk.construction.contains(i)).collect();
    if !(2..=512).contains(&lines.len()) { return vec![]; }
    let dist = |a: (f64, f64), b: (f64, f64)| (a.0-b.0).hypot(a.1-b.1);
    let mut pts = Vec::new();
    for (_, &(a, b)) in &lines {
        let (Some(&p), Some(&q)) = (sk.points.get(&a), sk.points.get(&b)) else { return vec![] };
        if ![p.0, p.1, q.0, q.1].iter().all(|v| v.is_finite()) || dist(p, q) <= EPS { return vec![]; }
        pts.extend([p, q]);
    }
    let near: Vec<Vec<usize>> = pts.iter().map(|&p| pts.iter().enumerate()
        .filter_map(|(j, &q)| (dist(p, q) <= EPS).then_some(j)).collect()).collect();
    if near.iter().any(|n| !(1..=2).contains(&n.len()) || n.iter().any(|&j| near[j] != *n)) { return vec![]; }
    let ends: Vec<_> = near.iter().enumerate().filter_map(|(i, n)| (n.len() == 1).then_some(i)).collect();
    if ends.len() != 2 { return vec![]; }
    let mut used = vec![false; lines.len()];
    let mut order = Vec::new();
    let mut at = ends[0];
    loop {
        let line = at / 2;
        if used[line] { return vec![]; }
        used[line] = true;
        order.push(line);
        let other = at ^ 1;
        if near[other].len() == 1 { break; }
        let Some(&next) = near[other].iter().find(|&&j| j != other) else { return vec![] };
        at = next;
    }
    if order.len() != lines.len() { return vec![]; }
    let on = |p: (f64, f64), a: (f64, f64), b: (f64, f64)| {
        let (dx, dy) = (b.0-a.0, b.1-a.1);
        let length = dx.hypot(dy);
        let cross = dx*(p.1-a.1)-dy*(p.0-a.0);
        let along = ((p.0-a.0)*dx+(p.1-a.1)*dy)/length;
        cross.abs() <= EPS*length && along >= -EPS && along <= length+EPS
    };
    let side = |p: (f64, f64), a: (f64, f64), b: (f64, f64)| {
        let (dx, dy) = (b.0-a.0, b.1-a.1);
        let v = (dx*(p.1-a.1)-dy*(p.0-a.0))/dx.hypot(dy);
        if v > EPS { 1 } else if v < -EPS { -1 } else { 0 }
    };
    for i in 0..lines.len() {
        let (a,b) = (pts[2*i], pts[2*i+1]);
        for j in i+1..lines.len() {
            let (c,d) = (pts[2*j], pts[2*j+1]);
            let shared = [2*i, 2*i+1].iter().any(|&l| [2*j, 2*j+1].iter().any(|k| near[l].contains(k)));
            if shared {
                if [a,b].iter().any(|&p| on(p,c,d) && dist(p,c)>EPS && dist(p,d)>EPS)
                    || [c,d].iter().any(|&p| on(p,a,b) && dist(p,a)>EPS && dist(p,b)>EPS) { return vec![]; }
            } else if (side(a,c,d)*side(b,c,d)<0 && side(c,a,b)*side(d,a,b)<0)
                || [a,b].iter().any(|&p| on(p,c,d)) || [c,d].iter().any(|&p| on(p,a,b)) {
                return vec![];
            }
        }
    }
    order.iter().map(|&i| format!("l{}", lines[i].0 + 1)).collect()
}

/// Python's `round(x, nd)`: the nearest decimal with `nd` places, as formatted.
pub fn py_round(x: f64, nd: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.nd$}").parse().unwrap_or(x)
}

#[cfg(test)]
mod split_chain_tests {
    use super::{split_curve_chain, Sketch};

    fn sketch(points: &[(f64, f64)], lines: &[(u32, u32)]) -> Sketch {
        let mut s = Sketch::new("Sketch", 0);
        s.points.extend(points.iter().enumerate().map(|(i, &p)| (i as u32 + 1, p)));
        s.lines.extend_from_slice(lines);
        s
    }

    #[test]
    fn rejects_unlisted_splines_in_straight_tools() {
        let mut s = sketch(&[(0., 0.), (1., 0.), (1., 1.)], &[(1, 2)]);
        assert!(super::straight_pattern_line(&s).is_some());
        assert!(super::single_split_curve(&s));
        s.splines.push(vec![1, 2, 3]);
        assert!(super::straight_pattern_line(&s).is_none());
        assert!(!super::single_split_curve(&s));
        s.lines.push((2, 3));
        assert!(split_curve_chain(&s).is_empty());
    }

    #[test]
    fn lists_curved_split_tools_without_construction() {
        let mut s = sketch(&[(0., 0.), (1., 0.), (0., 1.)], &[(1, 2)]);
        s.construction.insert(0);
        s.arcs = vec![(1, 2, 3)];
        s.circles = vec![(1, 1.)];
        s.construction_circles.insert(0);
        assert_eq!(super::split_curve_ids(&s), ["a1"]);
        assert!(super::single_split_curve(&s));
        s.arc_construction.insert(0);
        assert!(super::split_curve_ids(&s).is_empty());
        s.construction_circles.clear();
        assert_eq!(super::split_curve_ids(&s), ["c1"]);
        assert!(super::single_split_curve(&s));
        s.dropped.push("incomplete".into());
        assert!(!super::single_split_curve(&s));
    }

    #[test]
    fn orders_all_lines_and_ignores_construction() {
        let mut s = sketch(&[(0.,0.), (1.,0.), (1.,1.), (2.,1.), (5.,5.), (6.,6.)],
                           &[(2,3), (4,3), (2,1), (5,6)]);
        s.construction.insert(3);
        assert_eq!(split_curve_chain(&s), ["l2", "l1", "l3"]);
        s.arcs.push((1,2,3));
        assert!(split_curve_chain(&s).is_empty());
        s.construction_arcs.insert(0);
        assert_eq!(split_curve_chain(&s), ["l2", "l1", "l3"]);
        s.circles.push((1, 1.));
        assert!(split_curve_chain(&s).is_empty());
        s.construction_circles.insert(0);
        assert_eq!(split_curve_chain(&s), ["l2", "l1", "l3"]);
    }

    #[test]
    fn rejects_closed_disconnected_branched_crossing_and_degenerate() {
        let cases = [
            (vec![(0.,0.), (1.,0.), (1.,1.), (0.,1.)], vec![(1,2),(2,3),(3,4),(4,1)]),
            (vec![(0.,0.), (1.,0.), (2.,0.), (3.,0.)], vec![(1,2),(3,4)]),
            (vec![(0.,0.), (1.,0.), (2.,0.), (1.,1.)], vec![(1,2),(2,3),(2,4)]),
            (vec![(0.,0.), (2.,2.), (0.,2.), (2.,0.)], vec![(1,2),(2,3),(3,4)]),
            (vec![(0.,0.), (2.,0.), (1.,0.)], vec![(1,2),(2,3)]),
            (vec![(0.,0.), (1.,0.)], vec![(1,2),(2,3)]),
            (vec![(0.,0.), (1.,0.)], vec![(1,2),(2,2)]),
        ];
        for (points, lines) in cases {
            assert!(split_curve_chain(&sketch(&points, &lines)).is_empty());
        }
        let mut s = sketch(&[(0.,0.), (1.,0.), (1.,1.)], &[(1,2),(2,3)]);
        s.region.push(("line".into(), 1));
        assert!(split_curve_chain(&s).is_empty());
        s.region.clear();
        s.dropped.push("missing".into());
        assert!(split_curve_chain(&s).is_empty());
    }
}

#[cfg(test)]
mod feature_stream_tests {
    use super::{feature_stream, STREAM};
    use crate::swfile::SwFile;
    use std::collections::BTreeMap;

    fn toolbox_file(keywords: &str, resolved: &[&str]) -> SwFile {
        let mut streams: BTreeMap<String, Vec<u8>> = resolved
            .iter()
            .map(|name| ((*name).to_owned(), Vec::new()))
            .collect();
        streams.insert(
            "docProps/ISolidWorksInformation.xml".into(),
            br#"<properties><property name="IsToolboxPart"><vt:i4>1</vt:i4></property><property name="SW-Configuration Name"><vt:lpstr>M8 &amp; 45</vt:lpstr></property></properties>"#.to_vec(),
        );
        streams.insert("swXmlContents/KeyWords".into(), keywords.as_bytes().to_vec());
        SwFile { name: "test.SLDPRT".into(), container: "v2015", streams, warnings: vec![] }
    }

    #[test]
    fn toolbox_active_configuration_selects_matching_tree() {
        let sw = toolbox_file(
            r#"<Keywords><Configuration id="2" Name="Preview"/><Configuration id="4" Name="M8 &amp; 45"/></Keywords>"#,
            &[
                "Contents/Config-2-ResolvedFeatures",
                "Contents/Config-4-ResolvedFeatures",
            ],
        );
        assert_eq!(feature_stream(&sw).as_deref(), Some("Contents/Config-4-ResolvedFeatures"));
    }

    #[test]
    fn toolbox_selection_stays_unresolved_without_one_exact_match_and_keeps_config_zero() {
        let ambiguous = toolbox_file(
            r#"<Keywords><Configuration id="4" Name="M8 &amp; 45"/><Configuration id="5" Name="M8 &amp; 45"/></Keywords>"#,
            &[
                "Contents/Config-4-ResolvedFeatures",
                "Contents/Config-5-ResolvedFeatures",
            ],
        );
        assert_eq!(feature_stream(&ambiguous), None);

        let mut default = toolbox_file(
            r#"<Keywords><Configuration id="4" Name="M8 &amp; 45"/></Keywords>"#,
            &["Contents/Config-4-ResolvedFeatures"],
        );
        default.streams.insert(STREAM.into(), Vec::new());
        assert_eq!(feature_stream(&default).as_deref(), Some(STREAM));
    }
}
