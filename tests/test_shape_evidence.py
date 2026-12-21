from sw2sc import verify
from types import SimpleNamespace


def test_failed_kernel_process_cannot_prove_a_shape(monkeypatch):
    monkeypatch.setattr(verify.subprocess, "run", lambda *a, **kw:
                        SimpleNamespace(returncode=1, stdout=b'{"total":{"volume_mm3":0}}'))
    assert verify._raw_eval("cli", "design", "cut") is None


def test_failed_source_evaluation_cannot_start_a_boolean(monkeypatch):
    raw = {"total": {"volume_mm3": 10}, "timeline": [{"error": "failed"}], "bodies": [{"name": "Body"}]}
    monkeypatch.setattr(verify, "_raw_eval", lambda *a: raw)
    assert verify._difference_volume("cli", "a", "b") is None


def test_face_evidence_is_distinct_from_boolean_evidence(monkeypatch):
    raw = {"total": {"volume_mm3": 10, "area_mm2": 20}}
    metrics = {"volume": 10, "area": 20, "errors": []}
    monkeypatch.setattr(verify, "_raw_eval", lambda *args: raw)
    monkeypatch.setattr(verify, "_eval_from", lambda _: metrics)
    monkeypatch.setattr(verify, "same_shape_by_faces", lambda *args: True)
    monkeypatch.setattr(verify, "_difference_volume", lambda *args: None)
    assert verify.shape_evidence("cli", "a", "b") == "face_match"
    monkeypatch.setattr(verify, "_difference_volume", lambda *args: 0.0)
    assert verify.shape_evidence("cli", "a", "b") == "boolean_match"
    monkeypatch.setattr(verify, "_difference_volume", lambda *args: 1.0)
    assert verify.shape_evidence("cli", "a", "b") == "mismatch"
    monkeypatch.setattr(verify, "_difference_volume", lambda *args: float("nan"))
    assert verify.shape_evidence("cli", "a", "b") == "unverified"
