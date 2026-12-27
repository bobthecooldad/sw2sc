import importlib.util
import json
from pathlib import Path

import pytest

spec = importlib.util.spec_from_file_location(
    "delivery_regressions", Path(__file__).resolve().parents[1] / "plugin/tools/compare_delivery_regressions.py")
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


def verified(status="editable_verified", decoded=("D1", "D2"), linked=("D1", "D2")):
    return {"status": status, "dimensions": {"decoded": len(decoded), "retained": len(linked),
            "decoded_names": list(decoded), "linked": list(linked)}}


def test_loss_of_dimensions_or_geometry_is_a_regression():
    before = {"a": verified(), "b": verified("geometry_verified_dimensions_incomplete", linked=("D1",)),
              "c": {"status": "solid_only"}}
    after = {"a": verified("geometry_verified_dimensions_incomplete", linked=("D1",)),
             "b": {"status": "solid_only"}, "c": verified()}
    result = gate.compare(before, after)
    assert [r["file"] for r in result["lost"]] == ["a", "b"]
    assert [r["file"] for r in result["gained"]] == ["c"]
    assert not result["unverified"]


def test_equal_status_cannot_hide_lost_decoded_or_linked_dimensions():
    before = {"a": verified("geometry_verified_dimensions_incomplete", ("D1", "D2", "D3"), ("D1", "D2"))}
    after = {"a": verified("geometry_verified_dimensions_incomplete", ("D1", "D3"), ("D1",))}
    result = gate.compare(before, after)
    assert result["lost"][0]["decoded_dimensions_lost"] == ["D2"]
    assert result["lost"][0]["linked_dimensions_lost"] == ["D2"]


def test_verified_results_without_dimension_identities_are_unverified():
    result = gate.compare({"a": {"status": "editable_verified"}}, {"a": verified()})
    assert result["unverified"][0]["reason"] == "dimension identities unavailable"


def test_missing_or_unverified_results_cannot_pass_the_gate():
    result = gate.compare({"a": {"status": "editable_verified"}, "b": {"status": "unverified"}},
                          {"b": {"status": "solid_only"}, "c": {"status": "partial"}})
    assert len(result["unverified"]) == 3


def test_reports_reject_duplicate_and_empty_inputs(tmp_path):
    report = tmp_path / "report.jsonl"
    report.write_text("", encoding="utf8")
    with pytest.raises(ValueError, match="empty"):
        gate.read_report(report)
    line = json.dumps({"file": "part", "status": "editable_verified"})
    report.write_text(line + "\n" + line, encoding="utf8")
    with pytest.raises(ValueError, match="duplicate"):
        gate.read_report(report)
