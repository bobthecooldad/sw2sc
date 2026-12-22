"""An extrude its feature ends at a point of another sketch follows that point: a dimension that
only places the point sizes the solid."""
import json
import subprocess

import pytest

from sw2sc import features, verify

UPRIGHT = ((1., 0., 0.), (0., 0., 1.), (0., -1., 0.))


def boss_up_to(pid, depth=20., handles=(0, 2)):
    """A disc 10 above the ground, up to the point a sketch keeps 30 above it."""
    height = features.Sketch("Height", 0, points={7: (0., .03), 8: (0., 0.)})
    height.raw_point_ids = [7, None, 8]
    height.point_flags = {7: 0}
    height.origin_external = True
    height.dims = [("D1", "sgPntPntDist", .03, [("sgPointHandle", h) for h in handles])]
    height.relations = [(26, [[("point", handles[1]), ("point", handles[0])]])]
    height.add_plane((UPRIGHT, (0., 0., 0.)), "test")
    disc = features.Sketch("Disc", 1, points={2: (0., 0.)}, circles=[(2, .006)])
    disc.add_plane((features.FRONT, (0., 0., .01)), "test")
    feats = [features.Feature("sketch", s.name, n, "moProfileFeature_c", sketch=s) for n, s in enumerate((height, disc))]
    feats[0].fid, feats[1].fid = 12, 13
    feats.append(features.Feature("boss", "Boss", 2, "moExtrusion_c", profile="Disc", end_type=3, end_point=(12, pid)))
    return features.design("t", feats, {"Boss": ("positive", "new_body")}, None, True, {"span:Boss": depth})


def test_the_extent_names_the_point():
    d = boss_up_to(7)
    source, _disc, boss = d["features"]
    assert boss["extent"]["to_ref"] == {"type": "sketch_point", "sketch": source["id"], "point": "p7"}
    assert boss["extent"]["to"] == [0., 0., 30.]
    assert "Boss_D1" not in {p["name"] for p in d["params"]}


@pytest.mark.parametrize("change", [{"pid": 7, "depth": 21.}, {"pid": 9}])
def test_a_point_elsewhere_or_not_written_leaves_the_depth(change):
    boss = boss_up_to(**change)["features"][2]
    assert "to_ref" not in boss["extent"] and boss["extent"]["distance"] == "Boss_D1"


def test_the_solid_follows_the_dimension(tmp_path):
    cli = verify.find_cli()
    if not cli:
        pytest.skip("solidcraft-cli not found")
    d = boss_up_to(7)
    path = tmp_path / "part.solidcraft"
    for height in (30., 35.):
        next(p for p in d["params"] if p["name"] == "Height_D1")["expr"] = repr(height)
        path.write_text(json.dumps(d), encoding="utf-8")
        report = json.loads(subprocess.run([cli, "eval", str(path)], capture_output=True, timeout=180).stdout)
        assert report["bodies"][0]["bbox"]["max"][2] == pytest.approx(height)
