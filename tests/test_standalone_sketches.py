import copy
from sw2sc import features, standalone, verify


def sketch_feature():
    sk = features.Sketch("Profile", 0)
    sk.planes = [(((1., 0., 0.), (0., 1., 0.), (0., 0., 1.)), (0., 0., 0.), "record")]
    sk.points = {1: (0.01, 0.02)}
    sk.circles = [(1, 0.005)]
    return features.Feature("sketch", "Profile", 0, "sketch", sketch=sk)


def test_independent_sketch_requires_complete_unambiguous_records():
    sk = sketch_feature().sketch
    assert standalone.reason(sk) is None
    ambiguous = copy.deepcopy(sk)
    ambiguous.planes.append(ambiguous.planes[0])
    assert standalone.reason(ambiguous) is not None
    incomplete = copy.deepcopy(sk)
    incomplete.dropped.append("incomplete line")
    assert standalone.reason(incomplete) is not None
    missing = copy.deepcopy(sk)
    missing.circles = [(99, 0.005)]
    assert standalone.reason(missing) is not None
    used = copy.deepcopy(sk)
    used.used = True
    assert standalone.reason(used) is not None


def test_append_preserves_the_import_and_rejects_unchecked_sketches():
    f = sketch_feature()
    base = {"components": [{"id": 1}], "features": [{"id": 3, "type": "import", "component": 1, "step": "original"}],
            "params": [], "next_id": 4}
    summary = [{"kind": "sketch", "name": "Profile", "status": "read"}]
    out, count = standalone.append([f], base, summary)
    assert count == 1
    assert out["features"][0] == base["features"][0]
    assert out["features"][1]["type"] == "sketch"
    assert out["features"][1]["component"] == 1
    standalone.reject(summary)
    assert summary[0]["status"] == "tbd"

def test_generated_sketch_preserves_synthetic_import_in_solidcraft(tmp_path):
    import json
    import os
    import shutil
    import subprocess
    import pytest

    cli = os.environ.get("SOLIDCRAFT_CLI") or shutil.which("solidcraft-cli")
    if not cli:
        pytest.skip("SolidCraft CLI is required for the shape check")
    identity = [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0], [0, 0, 0, 1]]
    head = {"format": "solidcraft/74", "name": "Synthetic", "units": "mm", "params": [],
            "components": [{"id": 1, "name": "Body", "parent": 0}],
            "occurrences": [{"id": 2, "component": 1, "parent": 0, "name": "Body:1",
                             "transform": identity, "grounded": True}]}
    box = dict(head, features=[{"id": 3, "name": "Box", "type": "box", "component": 1,
                                "corner": [0, 0, 0], "length": "10", "width": "12", "height": "14",
                                "operation": "new_body", "body_names": ["Body"]}], next_id=4)
    box_path, step = tmp_path / "box.solidcraft", tmp_path / "body.step"
    box_path.write_text(json.dumps(box), encoding="utf8")
    subprocess.run([cli, "run", "--in", str(box_path), "--out", str(step), "--quiet"], check=True)
    base = dict(head, features=[{"id": 3, "name": "Body", "type": "import", "component": 1,
                                 "file": "body.step", "step": step.read_text(encoding="utf8")}], next_id=4)
    summary = [{"kind": "sketch", "name": "Profile", "status": "read"}]
    candidate, count = standalone.append([sketch_feature()], base, summary)
    assert count == 1
    assert candidate["features"][0] == base["features"][0]
    before, after = tmp_path / "before.solidcraft", tmp_path / "after.solidcraft"
    before.write_text(json.dumps(base), encoding="utf8")
    after.write_text(json.dumps(candidate), encoding="utf8")
    a, b = verify.evaluate(cli, str(before)), verify.evaluate(cli, str(after))
    assert verify.same(a, b) and verify.same_volume(a, b)
    assert verify.shape_evidence(cli, str(before), str(after)) == "boolean_match"
