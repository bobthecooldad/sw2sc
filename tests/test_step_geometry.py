"""Synthetic tests for checking a STEP round trip's geometric boundary."""
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "plugin/tools"))
import step_geometry  # noqa: E402
import check_shape  # noqa: E402
from sw2sc import step, xtgeom  # noqa: E402


def tetrahedron(scale=0.01):
    vertices = [xtgeom.Vertex(p) for p in ((0, 0, 0), (scale, 0, 0), (0, scale, 0), (0, 0, scale))]
    edges, faces = {}, []
    for indices in ((0, 2, 1), (0, 1, 3), (0, 3, 2), (1, 2, 3)):
        loop = []
        for a, b in zip(indices, indices[1:] + indices[:1]):
            key = tuple(sorted((a, b)))
            if key not in edges:
                p, q = (vertices[i] for i in key)
                direction = xtgeom.unit(xtgeom.sub(q.point, p.point))
                edges[key] = xtgeom.Edge(p, q, ("line", p.point, direction), True)
            loop.append((edges[key], (a, b) == key))
        p, q, r = (vertices[i].point for i in indices)
        x = xtgeom.unit(xtgeom.sub(q, p))
        normal = xtgeom.unit(xtgeom.cross(x, xtgeom.sub(r, p)))
        faces.append(xtgeom.Face(("plane", p, normal, x), True, [xtgeom.Loop(loop)]))
    body = xtgeom.Body("solid", [xtgeom.Shell(faces, True)])
    return step.write([body], "test")


def test_identical_boundaries_survive_entity_renumbering():
    original = tetrahedron()
    renumbered = re.sub(r"#(\d+)", lambda m: "#" + str(int(m[1]) + 1000), original)
    assert step_geometry.same_boundaries(original, renumbered)


def test_different_geometry_or_unsupported_files_cannot_verify():
    original = tetrahedron()
    assert not step_geometry.same_boundaries(original, tetrahedron(0.011))
    assert not step_geometry.same_boundaries(original, original.replace(".MILLI.", ".CENTI."))
    assert not step_geometry.same_boundaries(original, original.replace("PLANE('',", "UNKNOWN('',", 1))
    assert not step_geometry.same_boundaries(original, original.replace("CLOSED_SHELL(", "OPEN_SHELL(", 1))


def test_boundary_curve_changes_are_detected():
    original = tetrahedron()
    changed = re.sub(r"(EDGE_CURVE\('',#\d+,#\d+,#\d+,)\.T\.", r"\g<1>.F.", original, count=1)
    # A straight segment has no orientation-dependent locus.
    assert step_geometry.same_boundaries(original, changed)
    changed = original.replace("DIRECTION('',(1.0,0.0,0.0))", "DIRECTION('',(0.0,1.0,0.0))", 1)
    assert not step_geometry.same_boundaries(original, changed)


def test_spline_control_points_and_knots_are_part_of_the_boundary():
    es = {"1": "CARTESIAN_POINT('',(0.,0.,0.))", "2": "CARTESIAN_POINT('',(1.,0.,0.))",
          "3": "B_SPLINE_CURVE_WITH_KNOTS('',1,(#1,#2),.UNSPECIFIED.,.F.,.F.,(2,2),(0.,1.),.UNSPECIFIED.)"}
    original = step_geometry.spline(es, "3")
    changed = dict(es, **{"2": "CARTESIAN_POINT('',(1.,0.1,0.))"})
    assert not step_geometry.near(original, step_geometry.spline(changed, "3"))
    changed = dict(es, **{"3": es["3"].replace("(0.,1.)", "(0.,2.)")})
    assert not step_geometry.near(original, step_geometry.spline(changed, "3"))


def test_roundtrip_requires_meshing_warning_and_exact_boundaries(tmp_path, monkeypatch):
    import json
    from types import SimpleNamespace

    reference = {"features": [{"type": "import", "step": tetrahedron()}]}
    bodies = [{"closed": True, "volume_mm3": 1.0, "area_mm2": 2.0,
               "bbox": {"min": [0, 0, 0], "max": [1, 1, 1]}}]
    report = tmp_path / "compared.json"
    report.write_text(json.dumps([{"warnings": ["4 of its faces do not mesh"]}]), encoding="utf-8")
    def export(*args, **kwargs):
        Path(args[0][args[0].index("--out") + 1]).write_text(tetrahedron(), encoding="utf-8")
        return SimpleNamespace(returncode=0)
    def surfaces(cli, folder, design, ref):
        (folder / "compared.json").write_text(json.dumps([{"warnings": []}]), encoding="utf-8")
        return [], 0.001, bodies, bodies
    monkeypatch.setattr(check_shape.subprocess, "run", export)
    monkeypatch.setattr(check_shape, "surfaces", surfaces)
    assert check_shape.roundtrip_surfaces("cli", tmp_path, {}, reference, bodies, bodies) == 0.001
    reference["features"][0]["step"] = tetrahedron(0.011)
    assert check_shape.roundtrip_surfaces("cli", tmp_path, {}, reference, bodies, bodies) is None
    report.write_text(json.dumps([{"warnings": ["another warning"]}]), encoding="utf-8")
    assert check_shape.roundtrip_surfaces("cli", tmp_path, {}, reference, bodies, bodies) is None
    assert not check_shape.same_roundtrip_measurements(bodies[0], dict(bodies[0], volume_mm3=2.0))
