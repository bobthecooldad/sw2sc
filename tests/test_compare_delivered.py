import importlib.util
import json
from pathlib import Path
import zipfile


spec = importlib.util.spec_from_file_location("compare_delivered", Path(__file__).resolve().parents[1] / "plugin/tools/compare_delivered.py")
audit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audit)


def test_imported_fallback_is_never_an_editable_success():
    source = [{"name": "Pad", "kind": "boss", "status": "read"}]
    d = {"metadata": {"io.sw2sc.solidworks": {"feature_tree": source}},
         "features": [{"name": "Body", "type": "import"}]}
    status, missing = audit.structure(d)
    assert status == "solid_only" and missing
    d["features"] = [{"name": "Pad", "type": "extrude", "suppressed": True}]
    assert audit.structure(d)[0] == "partial"
    d["features"][0]["suppressed"] = False
    d["features"][0]["sketch"] = 1
    assert audit.structure(d)[0] == "partial"
    d["features"].append({"id": 1, "name": "Profile", "type": "sketch",
                          "sketch": {"curves": [{"type": "circle", "construction": False}]}})
    assert audit.structure(d) == ("editable", [])


def test_unresolved_or_missing_source_is_never_verified():
    assert audit.structure({})[0] == "unverified"
    d = {"metadata": {"io.sw2sc.solidworks": {"feature_tree": [
        {"name": "Pad", "kind": "tbd", "status": "tbd", "why": "unresolved"}]}},
         "features": [{"name": "Pad", "type": "extrude"}]}
    assert audit.structure(d)[0] == "partial"


def test_dimension_retention_requires_a_linked_model_parameter():
    source = [{"name": "Profile", "kind": "sketch", "sketch": {"dims": [
        ["D1", "distance", 1.0], ["D2", "distance", 2.0]]}}]
    design = {"params": [{"name": "Profile_D1", "model": True}, {"name": "Profile_D2", "model": True}],
              "features": [{"name": "Profile", "type": "sketch", "sketch": {
                  "constraints": [{"param": "Profile_D1"}]}}]}
    assert audit.dimension_retention(source, design) == {
        "decoded": 2, "retained": 1, "missing": ["Profile_D2"],
        "decoded_names": ["Profile_D1", "Profile_D2"], "linked": ["Profile_D1"]}


def test_summary_cannot_hide_a_source_feature_or_unresolved_record():
    source = [{"name": "Profile", "kind": "sketch", "sketch": {"planes": [1]}},
              {"name": "Pad", "kind": "boss"}]
    design = {"metadata": {"io.sw2sc.solidworks": {"feature_tree": [
        {"name": "Profile", "kind": "sketch", "status": "read"}]}}}
    assert audit.source_tree_agrees(source, design) == ["Pad: source boss absent from delivered summary"]
    design["metadata"]["io.sw2sc.solidworks"]["feature_tree"].append(
        {"name": "Pad", "kind": "boss", "status": "read"})
    assert audit.source_tree_agrees(source, design) == []
    source[1]["reason"] = "unresolved reference"
    assert audit.source_tree_agrees(source, design) == ["Pad: source feature remains unresolved"]


def test_profile_link_requires_the_source_sketch():
    source = [{"name": "Pad", "kind": "boss", "profile": "Profile"}]
    design = {"features": [{"id": 1, "name": "Profile", "type": "sketch"},
                           {"id": 2, "name": "Other", "type": "sketch"},
                           {"id": 3, "name": "Pad", "type": "extrude", "sketch": 2}]}
    assert audit.profile_links(source, design)
    design["features"][2]["sketch"] = 1
    assert audit.profile_links(source, design) == []


def test_coil_requires_a_delivered_section_and_source_profile():
    source = [{"name": "Cut", "kind": "sweepcut", "status": "read", "profile": "Section"}]
    design = {"metadata": {"io.sw2sc.solidworks": {"feature_tree": source}},
              "features": [{"id": 1, "name": "Section", "type": "sketch", "sketch": {"curves": []}},
                           {"id": 2, "name": "Cut", "type": "coil", "sketch": 1, "operation": "cut"}]}
    assert audit.structure(design)[0] == "partial"
    design["features"][0]["sketch"]["curves"] = [{"type": "line", "construction": False}]
    assert audit.structure(design) == ("editable", [])
    assert audit.profile_links(source, design) == []
    design["features"][1]["sketch"] = 3
    assert audit.profile_links(source, design)


def test_reads_host_document_and_plain_design(tmp_path):
    design = {"features": []}
    plain, host = tmp_path / "design.json", tmp_path / "design.sc"
    plain.write_text(json.dumps(design), encoding="utf-8")
    with zipfile.ZipFile(host, "w") as archive:
        archive.writestr("document.json", json.dumps(design))
    assert audit.read_delivery(plain) == audit.read_delivery(host) == design
