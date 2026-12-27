"""Recorded source frames add bounded candidates for linear patterns."""
import json
import math
import pathlib
import tempfile

from sw2sc import design, features, verify


ROTATED = ((0.6, 0.8, 0.0), (-0.8, 0.6, 0.0), (0.0, 0.0, 1.0))


def source(name, frame):
    sk = features.Sketch(name + "Sketch", 0)
    sk.add_plane((frame, (0.0, 0.0, 0.004)), "synthetic")
    return (features.Feature("sketch", sk.name, 0, features.SKETCH, sketch=sk),
            features.Feature("cut", name, 1, features.CUT, profile=sk.name, depth_mm=4))


def test_source_frames_must_agree_and_do_not_override_path():
    sk, cut = source("Cut", ROTATED)
    pattern = features.Feature("pattern", "Repeat", 2, "", sources=[cut.name])
    feats = [sk, cut, pattern]
    axes = verify._source_pattern_axes(pattern, feats, [cut], {})
    assert axes == [(0.6, 0.8, 0.0), (-0.6, -0.8, 0.0), (-0.8, 0.6, 0.0), (0.8, -0.6, 0.0)]
    pattern.path = "RecordedPath"
    assert verify._source_pattern_axes(pattern, feats, [cut], {}) == []
    pattern.path = None
    other_sk, other = source("Other", features.FRONT)
    pattern.sources.append(other.name)
    assert verify._source_pattern_axes(pattern, feats + [other_sk, other], [cut, other], {}) == []
    pattern.sources = ["missing"]
    assert verify._source_pattern_axes(pattern, feats, [cut], {}) == []
    pattern.sources = [cut.name]
    bad_frame = ((2.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))
    sk.sketch.planes[0] = (bad_frame, (0.0, 0.0, 0.004), "synthetic")
    assert verify._source_pattern_axes(pattern, feats, [cut], {}) == []


def test_rotated_pattern_matches_explicit_cuts():
    cli = verify.find_cli()
    if not cli:
        import pytest
        pytest.skip("SolidCraft CLI unavailable")

    def rectangle(name, points, frame, origin, kind, depth):
        sk = features.Sketch(name + "Sketch", 0)
        sk.points = {i + 1: (x / 1000, y / 1000) for i, (x, y) in enumerate(points)}
        sk.lines = [(1, 2), (2, 3), (3, 4), (4, 1)]
        sk.add_plane((frame, origin), "synthetic")
        return [features.Feature("sketch", sk.name, 0, features.SKETCH, sketch=sk),
                features.Feature(kind, name, 1, features.BOSS if kind == "boss" else features.CUT,
                                 profile=sk.name, depth_mm=depth)]

    base = rectangle("Base", [(0, 0), (30, 0), (30, 30), (0, 30)], features.FRONT, (0, 0, 0), "boss", 4)
    points = [(0, 0), (2, 0), (2, 1), (0, 1)]
    cut = rectangle("Cut", points, ROTATED, (0.010, 0.010, 0.004), "cut", 4)
    other = rectangle("Other", points, ROTATED, (0.013, 0.014, 0.004), "cut", 4)
    repeat = features.Feature("pattern", "Repeat", 2, "", sources=["Cut"])
    direction = verify._source_pattern_axes(repeat, base + cut + [repeat], [base[1], cut[1]], {})[0]
    pattern = {"type": "rectangular", "dir1": direction, "count1": "2", "spacing1": "5"}
    wrong = dict(pattern, dir1=[1, 0, 0])
    choices = {"Cut": ("negative", "cut"), "Other": ("negative", "cut")}
    explicit = design.design("Explicit", base + cut + other, choices)
    actual = design.design("Pattern", base + cut + [repeat], choices, fillets={"pattern:Repeat": (pattern, ["Cut"])})
    incorrect = design.design("Wrong", base + cut + [repeat], choices, fillets={"pattern:Repeat": (wrong, ["Cut"])})
    with tempfile.TemporaryDirectory() as folder:
        paths = [pathlib.Path(folder) / (name + ".solidcraft") for name in ("explicit", "pattern", "wrong")]
        for path, doc in zip(paths, (explicit, actual, incorrect)):
            path.write_text(json.dumps(doc), encoding="utf-8")
        assert verify.shape_evidence(cli, str(paths[0]), str(paths[1])) == "boolean_match"
        assert verify.shape_evidence(cli, str(paths[0]), str(paths[2])) != "boolean_match"
