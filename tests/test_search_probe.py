"""Guided searches preserve the deadline and try individual frame changes first."""
from types import SimpleNamespace

from sw2sc import verify


def test_guided_search_advances_to_the_next_frame_without_changing_deadline(monkeypatch, tmp_path):
    sketch = SimpleNamespace(planes=[(None, None, "")] * 3, alt_centres=set(), points={}, lines=[], arcs=[])
    features = [SimpleNamespace(name="Sketch", kind="sketch", sketch=sketch)]
    seen = []

    def sequential(name, feats, choices, planes, constraints, cli, tmp, ref, reach, ref_edges=None):
        seen.append((planes["Sketch"], dict(choices), verify._deadline[0]))
        if planes["Sketch"] == 1:
            yield {"features": []}

    monkeypatch.setattr(verify, "_sequential", sequential)
    monkeypatch.setattr(verify, "_judge", lambda *args: True)
    monkeypatch.setattr(verify, "same_shape", lambda *args: True)
    old = verify._deadline[0]
    try:
        verify._deadline[0] = 99999999999.0
        result = verify._search("part", features, [], [], features, ["positive"], [],
                                str(tmp_path / "candidate.json"), "cli", {}, True, "ref", guided=True)
        assert result == {"features": []}
        assert [(plane, choices) for plane, choices, _ in seen] == [(0, {}), (1, {})]
        assert all(deadline == 99999999999.0 for _, _, deadline in seen)
        assert verify._deadline[0] == 99999999999.0
    finally:
        verify._deadline[0] = old
