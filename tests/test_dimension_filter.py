from sw2sc.design import _retain_sketch_dimensions
from sw2sc.verify import sketch_dimension_coverage
from types import SimpleNamespace


def test_dimension_filter_keeps_linked_parameters_and_updates_counters():
    feature = {"sketch": {"constraints": [
        {"id": "k1", "type": "coincident"},
        {"id": "k2", "type": "distance", "param": "Profile_D1", "value": 12},
        {"id": "k3", "type": "horizontal"},
        {"id": "k4", "type": "radius", "param": "Profile_D2", "value": 3},
    ], "counters": {"k": 4}}}
    _retain_sketch_dimensions(feature)
    assert feature["sketch"]["counters"]["k"] == 2
    assert [c["id"] for c in feature["sketch"]["constraints"]] == ["k1", "k2"]
    assert [c["param"] for c in feature["sketch"]["constraints"]] == ["Profile_D1", "Profile_D2"]


def test_coverage_requires_a_linked_model_dimension():
    source = [SimpleNamespace(kind="sketch", name="Profile", sketch=SimpleNamespace(
        dims=[("D1", "distance", 0.01, []), ("D2", "distance", 0.02, [])]))]
    design = {"params": [{"name": "Profile_D1", "model": True}, {"name": "Profile_D2", "model": True}],
              "features": [{"name": "Profile", "type": "sketch", "sketch": {"constraints": [{"param": "Profile_D1"}]}}]}
    assert sketch_dimension_coverage(source, design) == {"decoded": 2, "retained": 1, "missing": ["Profile_D2"]}
    design["params"].append({"name": "radial", "model": True, "expr": "Profile_D2 / 2"})
    design["features"][0]["sketch"]["constraints"].append({"param": "radial"})
    assert sketch_dimension_coverage(source, design) == {"decoded": 2, "retained": 2, "missing": []}
