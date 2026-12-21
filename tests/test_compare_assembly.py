import importlib.util
from pathlib import Path
from types import SimpleNamespace as Record

spec = importlib.util.spec_from_file_location(
    "compare_assembly", Path(__file__).resolve().parents[1] / "plugin/tools/compare_assembly.py")
audit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audit)


def reference(name, number, model_ref, hidden=False, suppressed=False):
    return Record(name=name, number=number, model_ref=model_ref, hidden=hidden,
                  suppressed=suppressed, transform=[])


def fixture():
    tree = Record(root="root", models={
        "root": Record(doc_type="ASSEMBLY", refs=[reference("Group", 1, "group"),
                                                   reference("Group", 2, "group")]),
        "group": Record(doc_type="ASSEMBLY", refs=[reference("Part", 1, "part", hidden=True)]),
        "part": Record(doc_type="PART", refs=[]),
    })
    identity = [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0], [0, 0, 0, 1]]
    design = {
        "components": [{"id": 1}, {"id": 2}],
        "occurrences": [
            {"id": 3, "parent": 0, "component": 1, "name": "Group:1", "transform": identity},
            {"id": 4, "parent": 0, "component": 1, "name": "Group:2", "transform": identity},
            {"id": 5, "parent": 1, "component": 2, "name": "Part:1", "transform": identity},
        ],
        "visibility": {"hidden_occurrences": [[3, 5], [4, 5]]},
        "features": [{"component": 2, "type": "import", "step_blob": "part.step"}],
        "assembly": {"joints": [{"name": "Mate"}]},
    }
    return tree, design


def test_nested_repeated_instances_and_visibility_are_checked():
    tree, design = fixture()
    result = audit.audit(tree, design, {"part.step"}, [Record(name="Mate")])
    assert result["status"] == "structure_match"
    assert result["counts"]["matched_occurrences"] == 4
    assert result["counts"]["parts_with_geometry"] == 1
    assert result["shape_verification"] == "not_checked"
    assert result["mate_coverage"]["status"] == "names_only"
    design["visibility"]["hidden_occurrences"].pop()
    assert audit.audit(tree, design, {"part.step"})["problems"]["missing_hidden_path"] == 1


def test_missing_geometry_transform_and_unexpected_occurrences_are_reported():
    tree, design = fixture()
    design["occurrences"][2]["transform"] = [[1, 0], [0, 1]]
    design["occurrences"].append({"id": 6, "parent": 0, "component": 2, "name": "Extra:1"})
    result = audit.audit(tree, design)
    assert result["status"] == "mismatch"
    assert result["problems"]["transform_mismatch"] == 2
    assert result["problems"]["extra_occurrence"] == 1
    assert result["problems"]["part_geometry_missing"] == 1


def test_ambiguous_identity_and_incomplete_source_cannot_pass():
    tree, design = fixture()
    design["occurrences"][1]["component"] = 2
    assert audit.audit(tree, design, {"part.step"})["problems"]["component_identity_mismatch"] == 1
    assert audit.audit(None, design)["status"] == "unverified"
    assert audit.audit(tree, design, limit=1)["problems"]["occurrence_limit"] == 1


def test_missing_mate_names_do_not_verify_joint_behavior():
    tree, design = fixture()
    result = audit.audit(tree, design, {"part.step"}, [Record(name="Other")])
    assert result["mate_coverage"] == {"status": "names_only", "delivered_joints": 1,
                                       "decoded_mates": 1, "missing_names": 1, "extra_names": 1}