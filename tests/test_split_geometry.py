"""Exercise a synthetic curved split tool against the SolidCraft evaluator."""
import math
import os

import pytest

from sw2sc import features, verify


@pytest.mark.skipif(not os.environ.get("SOLIDCRAFT_CLI"), reason="SolidCraft CLI is not configured")
@pytest.mark.parametrize("radius,height", [(3.0, 2.0), (4.0, 5.0)])
def test_curved_split_rebuilds_both_pieces_and_can_keep_either(tmp_path, radius, height):
    cli = os.environ["SOLIDCRAFT_CLI"]
    frame = ((1, 0, 0), (0, 1, 0), (0, 0, 1))

    def sketch(name, points, z):
        sk = features.Sketch(name, 0)
        sk.points = dict(enumerate(points, 1))
        sk.planes = [(frame, (0, 0, z), "synthetic")]
        return sk

    outline = sketch("Outline", [(-.01, -.01), (.01, -.01), (.01, .01), (-.01, .01)], 0)
    outline.lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
    circle = sketch("Circle", [(0, 0)], .01)
    circle.circles = [(1, radius / 1000)]
    fs = [features.Feature("sketch", "Outline", 0, "sketch", sketch=outline),
          features.Feature("boss", "Block", 1, "boss", profile="Outline", depth_mm=10, fid=11),
          features.Feature("sketch", "Circle", 2, "sketch", sketch=circle),
          features.Feature("boss", "Boss", 3, "boss", profile="Circle", depth_mm=height, fid=12),
          features.Feature("split", "Split", 4, "split", mirror_face=("side", 12, 4))]
    tools = verify._split_face_tools(fs[-1], fs, {}, {}, False, {}, "Synthetic", cli, str(tmp_path))
    assert len(tools) == 1 and "tool" in tools[0]
    results = []
    for keep in (None, 0, 1):
        picks = {"split:Split": (tools[0], keep)}
        d = features.design("Synthetic", fs, {}, fillets=picks)
        path = tmp_path / ("split-" + str(keep) + ".solidcraft")
        import json
        path.write_text(json.dumps(d), encoding="utf8")
        result = verify.evaluate(cli, str(path))
        assert result and not result["errors"]
        results.append(result)
    inner = math.pi * radius ** 2 * (10 + height)
    outer = 4000 - math.pi * radius ** 2 * 10
    assert len(results[0]["bodies"]) == 2
    assert math.isclose(results[0]["volume"], inner + outer, rel_tol=1e-8)
    assert sorted(r["volume"] for r in results[1:]) == pytest.approx(sorted([inner, outer]), rel=1e-8)
    assert all(len(r["bodies"]) == 1 for r in results[1:])


@pytest.mark.skipif(not os.environ.get("SOLIDCRAFT_CLI"), reason="SolidCraft CLI is not configured")
@pytest.mark.parametrize("kind", ["arc", "circle"])
def test_individual_curved_sketch_tool_splits_solid(tmp_path, kind):
    import json
    cli = os.environ["SOLIDCRAFT_CLI"]
    frame = ((1, 0, 0), (0, 1, 0), (0, 0, 1))
    outline = features.Sketch("Outline", 0)
    outline.points = {1: (-.01, -.01), 2: (.01, -.01), 3: (.01, .01), 4: (-.01, .01)}
    outline.lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
    outline.planes = [(frame, (0, 0, 0), "synthetic")]
    tool = features.Sketch("Tool", 2)
    tool.planes = [(frame, (0, 0, 0), "synthetic")]
    if kind == "arc":
        tool.points = {1: (-.012, 0), 2: (.012, 0), 3: (0, -.012)}
        tool.arcs = [(1, 2, 3)]
        radius = math.sqrt(288)
        above_integral = -240 + 10 * math.sqrt(188) + 288 * math.asin(10 / radius)
        expected = sorted([(200 - above_integral) * 10, (200 + above_integral) * 10])
    else:
        tool.points = {1: (0, 0)}
        tool.circles = [(1, .003)]
        expected = sorted([90 * math.pi, 4000 - 90 * math.pi])
    curves = features.split_curve_ids(tool)
    assert len(curves) == 1
    fs = [features.Feature("sketch", "Outline", 0, "sketch", sketch=outline),
          features.Feature("boss", "Block", 1, "boss", profile="Outline", depth_mm=10),
          features.Feature("sketch", "Tool", 2, "sketch", sketch=tool),
          features.Feature("split", "Split", 3, "split", profile="Tool")]
    volumes = []
    for keep in (0, 1):
        d = features.design("Synthetic", fs, {}, fillets={"split:Split": ({"line": curves[0]}, keep)})
        path = tmp_path / ("split-" + str(keep) + ".solidcraft")
        path.write_text(json.dumps(d), encoding="utf8")
        r = verify.evaluate(cli, str(path))
        assert r and not r["errors"] and len(r["bodies"]) == 1
        volumes.append(r["volume"])
    assert sorted(volumes) == pytest.approx(expected, rel=1e-8)
