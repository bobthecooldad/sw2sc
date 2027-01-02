//! Prints each file's features (every field) as JSON lines, to compare with the Python.
#![recursion_limit = "256"]
use serde_json::{json, Value};
use sw2sc_core::features::{read, Edge, FaceRef, Feature, Frame};
use sw2sc_core::swfile::SwFile;

fn face(f: &FaceRef) -> Value {
    json!([f.kind(), f.fid, f.v])
}
fn edge(e: &Edge) -> Value {
    json!([face(&e.0), face(&e.1)])
}
fn frame(f: &Frame) -> Value {
    json!([f.0, f.1])
}

fn feature(f: &Feature) -> Value {
    let sk = f.sketch.as_ref().map(|s| {
        json!({
            "name": s.name, "offset": s.offset, "end": s.end,
            "points": s.points.iter().map(|(k, v)| json!([k, v.0, v.1])).collect::<Vec<_>>(),
            "lines": s.lines, "spatial_lines": s.spatial_lines, "spatial_points": s.spatial_points, 
            "spatial_dims": s.spatial_dims.iter().map(|(n, v, ops)| json!([n, v, ops.iter().map(|(h, i)| json!([format!("{h:?}").to_lowercase(), i])).collect::<Vec<_>>()])).collect::<Vec<_>>(),
            "fixed_points": s.fixed_points, "construction": s.construction.iter().collect::<Vec<_>>(), "arc_construction": s.arc_construction.iter().collect::<Vec<_>>(),

            "alt_centres": s.alt_centres.iter().map(|(k, v)| json!([k, v.0, v.1])).collect::<Vec<_>>(),
            "dropped": s.dropped, "point_flags": s.point_flags.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
            "placed_points": s.placed_points,
            "region": s.region, "chain": s.chain, "arcs": s.arcs, "circles": s.circles,
            "planes": s.planes.iter().map(|(f, h)| json!([frame(f), h])).collect::<Vec<_>>(),
            "problems": s.problems,
            "texts": s.texts.iter().map(|t| json!({
                "words": t.words, "display_position": t.display_position, "mode": t.mode,
                "font": t.font, "height": t.height, "size_hint": t.size_hint,
                "contours": t.contours.iter().map(|c| c.iter().map(|p| json!({
                    "kind": p.kind, "points": p.points
                })).collect::<Vec<_>>()).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "curve_of": s.curve_of.iter().map(|(k, v)| json!([k.0, k.1, v])).collect::<Vec<_>>(),
            "dims": s.dims.iter().map(|d| json!([d.name, d.cls, d.value, d.handles.iter().map(|h| json!([h.cls, h.id])).collect::<Vec<_>>()])).collect::<Vec<_>>(),
            "relations": s.relations.iter().map(|r| json!([r.kind, r.groups.iter().map(|g| g.iter().map(|h| json!([h.cls, h.id])).collect::<Vec<_>>()).collect::<Vec<_>>()])).collect::<Vec<_>>(),
            "counts": s.counts, "used": s.used, "handle_shift": s.handle_shift,
            "construction_circles": s.construction_circles.iter().collect::<std::collections::BTreeSet<_>>(), "raw_points": s.raw_point_ids,
            "record_lines": s.record_lines, "record_rounds": s.record_circles, "chain_curves": s.chain_curves,
            "numbered": s.numbered, "splines": s.splines.len(), "ellipses": s.ellipses, "conics": s.conics,
        })
    });
    let mut j = json!({
        "kind": f.kind, "name": f.name, "offset": f.offset, "cls": f.cls, "sketch": sk,
        "depth_mm": f.depth_mm, "profile": f.profile, "selected_loops": f.selected_loops, "regions": f.regions, "regions_unread": f.regions_unread, "edge_regions": f.edge_regions.as_ref().map(|e| &e.1), "split_chain": f.split_chain, "reason": f.reason, "frame": f.frame.as_ref().map(frame),
        "surface_body_id": f.surface_body_id, "surface_source": f.surface_source, "surface_thickness_mm": f.surface_thickness_mm,
        "surface_offset_mm": f.surface_offset_mm, "surface_extend_mm": f.surface_extend_mm,
        "surface_face_curve": f.surface_face_curve, "surface_edge_curves": f.surface_edge_curves, "surface_extend_edge_curves": f.surface_extend_edge_curves,
        "end_type": f.end_type, "end_plane": f.end_plane.as_ref().map(frame), "end_point": f.end_point,
        "through_all": f.through_all, "mid_plane": f.mid_plane, "both_ways": f.both_ways, "depth_sides_mm": f.depth_sides_mm, "draft_deg_sides": f.draft_deg_sides, "angle_deg": f.angle_deg, "fid": f.fid, "radius_mm": f.radius_mm, "full_round": f.full_round,
        "chamfer_deg": f.chamfer_deg, "chamfer_mm2": f.chamfer_mm2, "chamfer_dim2": f.chamfer_dim2, "hole": f.hole, "alt_kind": f.alt_kind, "own_body": f.own_body, "from_face": f.from_face,
        "edge_lines": f.edge_lines, "round_axes": f.round_axes.iter().map(|(p, a, r)| json!([p, a, r])).collect::<Vec<_>>(),
        "own_faces": f.own_faces.iter().map(|(p, n, c)| json!([p, n, c])).collect::<Vec<_>>(),
        "own_cones": f.own_cones.iter().map(|(p, a, r, s)| json!([p, a, r, s])).collect::<Vec<_>>(),
        "mirror_face": f.mirror_face.as_ref().map(face), "mirror_planes": f.mirror_planes.iter().map(frame).collect::<Vec<_>>(),
        "thread": f.thread, "pattern": f.pattern, "thin_mm": f.thin_mm, "alt_thin_mm": f.alt_thin_mm, "dome_mm": f.dome_mm, "path": f.path, "frame_member": f.frame_member.as_ref().map(|m| json!({"line": m.line, "point_handle": m.point_handle, "profile_kind": m.profile_kind, "angle_deg": m.angle_deg, "mirror": m.mirror, "dimensions": m.dimensions, "section_sketch": m.section_sketch, "orientations": m.orientations.iter().map(|(choice, o)| json!([choice, o.angle_deg, o.swap_dimensions, o.mirror])).collect::<Vec<_>>()})), "translate": f.translate, "rib": f.rib, "scale": f.scale,
        "draft_deg": f.draft_deg, "draft_selection": f.draft_selection, "move_selection": f.move_selection, "move_mm": f.move_mm, "move_translation": f.move_translation, "variable_radii_mm": f.variable_radii_mm, "variable_edge_ids": f.variable_edge_ids, "variable_radius_points": f.variable_radius_points, "variable_edge_controls": f.variable_edge_controls,

        "edges": f.edges.iter().map(edge).collect::<Vec<_>>(), "edge_ends": f.edge_ends.iter().map(edge).collect::<Vec<_>>(),
    });
    // (a draft's faces, only where it has some: the other features' dumps as before)
    if !f.sources.is_empty() {
        j["sources"] = json!(f.sources);
    }
    if !f.rips.is_empty() {
        j["rips"] = json!(f.rips);
    }
    if !f.draft_faces.is_empty() {
        j["draft_faces"] = json!(f.draft_faces.iter().map(face).collect::<Vec<_>>());
    }
    if let Some(d) = &f.draft_record {
        j["draft_record"] = json!([d.points, d.origin, d.pull, d.sources]);
    }
    j
}

fn main() {
    for p in std::env::args().skip(1) {
        let line = match SwFile::open(std::path::Path::new(&p)) {
            Ok(sw) => match read(&sw) {
                Some(fs) => json!({"file": p, "features": fs.iter().map(feature).collect::<Vec<_>>()}),
                None => json!({"file": p, "features": null}),
            },
            Err(e) => json!({"file": p, "error": e.0}),
        };
        println!("{line}");
    }
}
