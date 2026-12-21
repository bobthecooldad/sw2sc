from sw2sc import features, solidcraft


def test_readable_spatial_sketch_is_partial_without_a_reference(monkeypatch):
    sketch = features.Sketch("Path", 0)
    sketch.add_plane((((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 0)), "frame")
    sketch.spatial_lines.append((7, (0, 0, 0), (0.001, 0.002, 0.003)))
    sketch.problems.append("remaining curves unresolved")
    feature = features.Feature("sketch", "Path", 0, "", sketch=sketch)
    monkeypatch.setattr(solidcraft, "SwFile", lambda _: None)
    monkeypatch.setattr(features, "read", lambda _: [feature])
    design = {"components": [{"id": 1}], "next_id": 3, "features": [], "params": [],
              "metadata": {solidcraft.METADATA_KEY: {}}}
    report = solidcraft.Report(source="synthetic")
    result = solidcraft._sketches_without_solid(design, "synthetic", "Part", report)
    assert result["features"][0]["type"] == "sketch"
    assert result["features"][0]["component"] == 1
    assert result["features"][0]["sketch"]["wires"][0]["pts"][1] == [1, 2, 3]
    assert result["metadata"][solidcraft.METADATA_KEY]["feature_tree"][0]["status"] == "tbd"
    assert "no saved solid checked" in report.stats["feature_tree"]


def test_missing_solid_does_not_hide_solid_features_or_empty_sketches(monkeypatch):
    monkeypatch.setattr(solidcraft, "SwFile", lambda _: None)
    design = {"components": [{"id": 1}], "next_id": 3, "features": [], "params": [],
              "metadata": {solidcraft.METADATA_KEY: {}}}
    report = solidcraft.Report(source="synthetic")
    monkeypatch.setattr(features, "read", lambda _: [features.Feature("boss", "Boss", 0, "")])
    assert solidcraft._sketches_without_solid(design, "synthetic", "Part", report) is None
    empty = features.Feature("sketch", "Sketch", 0, "", sketch=features.Sketch("Sketch", 0))
    monkeypatch.setattr(features, "read", lambda _: [empty])
    assert solidcraft._sketches_without_solid(design, "synthetic", "Part", report) is None


def test_unreadable_sketch_remains_unresolved_alongside_a_readable_one(monkeypatch):
    sketch = features.Sketch("Profile", 0)
    sketch.add_plane((((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 0)), "frame")
    sketch.points = {1: (0, 0), 2: (0.01, 0)}
    sketch.lines = [(1, 2)]
    items = [features.Feature("sketch", "Profile", 0, "", sketch=sketch),
             features.Feature("sketch", "Unresolved", 1, "")]
    monkeypatch.setattr(solidcraft, "SwFile", lambda _: None)
    monkeypatch.setattr(features, "read", lambda _: items)
    design = {"components": [{"id": 1}], "next_id": 3, "features": [], "params": [],
              "metadata": {solidcraft.METADATA_KEY: {}}}
    result = solidcraft._sketches_without_solid(design, "synthetic", "Part", solidcraft.Report(source="synthetic"))
    summary = result["metadata"][solidcraft.METADATA_KEY]["feature_tree"]
    assert [item["status"] for item in summary] == ["read", "tbd"]
    assert len(result["features"]) == 1
