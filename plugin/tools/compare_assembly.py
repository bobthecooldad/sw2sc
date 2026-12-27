"""Compare an actual assembly delivery with the saved component tree.

This checks placements, visibility and the presence of component geometry.
Geometry presence and matching mate names do not verify shape or joint behavior.
Use a separate shape comparison for each resolved part.
"""
import argparse
from collections import Counter, defaultdict, deque
import json
import math
from pathlib import Path
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from sw2sc import mates, model, solidcraft
from sw2sc.swfile import SwFile


def matrix_matches(expected, actual, tolerance=1e-6):
    """Compare rigid placement matrices in the target's millimetre units."""
    if expected is None or not isinstance(actual, list) or len(actual) != 4:
        return False
    if any(not isinstance(row, list) or len(row) != 4 for row in actual):
        return False
    try:
        return all(math.isfinite(y) and abs(x - y) <= tolerance
                   for a, b in zip(expected, actual) for x, y in zip(a, b))
    except (TypeError, ValueError):
        return False


def audit(tree, design, blobs=(), source_mates=None, limit=100_000):
    """Check the delivered definition graph and each expanded occurrence path."""
    counts = Counter()
    problems = Counter()
    if tree is None or tree.root not in tree.models:
        return {"status": "unverified", "problems": {"source_tree_unavailable": 1}}
    components = design.get("components") or []
    occurrences = design.get("occurrences") or []
    features = design.get("features") or []
    component_by_id = {c.get("id"): c for c in components}
    if None in component_by_id or 0 in component_by_id or len(component_by_id) != len(components):
        problems["invalid_component_id"] += 1
    occurrence_ids = {o.get("id") for o in occurrences}
    if None in occurrence_ids or len(occurrence_ids) != len(occurrences):
        problems["invalid_occurrence_id"] += 1
    by_parent_name = defaultdict(list)
    for o in occurrences:
        by_parent_name[(o.get("parent"), o.get("name"))].append(o)
    hidden = set()
    for path in (design.get("visibility") or {}).get("hidden_occurrences", []):
        if not isinstance(path, list) or any(not isinstance(i, int) for i in path):
            problems["invalid_hidden_path"] += 1
        else:
            hidden.add(tuple(path))
    expected_hidden = set()
    model_to_component = {tree.root: 0}
    component_to_model = {0: tree.root}
    matched_ids = set()
    queue = deque([(tree.root, 0, (), frozenset())])
    while queue:
        mid, parent, path, ancestors = queue.popleft()
        if mid in ancestors or len(path) > 32:
            problems["cycle_or_depth_limit"] += 1
            continue
        source = tree.models.get(mid)
        if source is None:
            problems["source_definition_missing"] += 1
            continue
        for ref in source.refs:
            counts["expected_occurrences"] += 1
            if counts["expected_occurrences"] > limit:
                problems["occurrence_limit"] += 1
                queue.clear()
                break
            matches = by_parent_name.get((parent, "{}:{}".format(ref.name, ref.number)), [])
            if len(matches) != 1:
                problems["missing_or_ambiguous_occurrence"] += 1
                continue
            occurrence = matches[0]
            oid, cid = occurrence.get("id"), occurrence.get("component")
            if oid is None or cid not in component_by_id or ref.model_ref not in tree.models:
                problems["unresolved_component"] += 1
                continue
            old_cid = model_to_component.get(ref.model_ref, cid)
            old_mid = component_to_model.get(cid, ref.model_ref)
            if old_cid != cid or old_mid != ref.model_ref:
                problems["component_identity_mismatch"] += 1
                continue
            model_to_component[ref.model_ref] = cid
            component_to_model[cid] = ref.model_ref
            matched_ids.add(oid)
            counts["matched_occurrences"] += 1
            if not matrix_matches(solidcraft._matrix(ref.transform), occurrence.get("transform")):
                problems["transform_mismatch"] += 1
            child_path = path + (oid,)
            if ref.hidden or ref.suppressed:
                expected_hidden.add(child_path)
            queue.append((ref.model_ref, cid, child_path, ancestors | {mid}))
    if not problems["occurrence_limit"]:
        problems["extra_occurrence"] += len(occurrence_ids - matched_ids)
        problems["extra_hidden_path"] += len(hidden - expected_hidden)
        problems["missing_hidden_path"] += len(expected_hidden - hidden)
        problems["extra_component"] += len(set(component_by_id) - set(component_to_model))
    counts["component_definitions"] = len(component_by_id)
    counts["hidden_paths"] = len(hidden)
    solid_types = {"import", "extrude", "revolve", "sweep", "loft", "hole", "fillet",
                   "chamfer", "shell", "mirror", "pattern", "combine", "sheet_base"}
    for mid, cid in model_to_component.items():
        source = tree.models.get(mid)
        if cid == 0 or source is None or source.doc_type != "PART":
            continue
        counts["part_definitions"] += 1
        present = any(f.get("component") == cid and not f.get("suppressed")
                      and f.get("type") in solid_types
                      and (f.get("type") != "import" or bool(f.get("step")) or f.get("step_blob") in blobs)
                      for f in features)
        if present:
            counts["parts_with_geometry"] += 1
        else:
            problems["part_geometry_missing"] += 1
    joint_names = Counter(j.get("name") for j in (design.get("assembly") or {}).get("joints", []))
    mate_coverage = {"status": "unverified", "delivered_joints": sum(joint_names.values())}
    if source_mates is not None:
        names = Counter(m.name for m in source_mates)
        mate_coverage.update(decoded_mates=sum(names.values()),
                             missing_names=sum((names - joint_names).values()),
                             extra_names=sum((joint_names - names).values()),
                             status="names_only")
    problems = {key: value for key, value in sorted(problems.items()) if value}
    return {"status": "mismatch" if problems else "structure_match",
            "counts": dict(counts), "problems": problems,
            "mate_coverage": mate_coverage, "shape_verification": "not_checked"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="source assembly")
    parser.add_argument("delivery", type=Path, help="host-saved .sc document or design JSON")
    args = parser.parse_args()
    sw = SwFile(str(args.source))
    tree_xml = sw.xml("swXmlContents/COMPINSTANCETREE")
    tree = model.parse_tree(tree_xml) if tree_xml else None
    if zipfile.is_zipfile(args.delivery):
        with zipfile.ZipFile(args.delivery) as archive:
            design = json.loads(archive.read("document.json"))
            blobs = {item.filename for item in archive.infolist() if item.file_size > 0}
    else:
        design = json.loads(args.delivery.read_text(encoding="utf-8"))
        blobs = set()
    result = audit(tree, design, blobs, mates.read(sw))
    print(json.dumps(result, indent=2))
    coverage = result.get("mate_coverage", {})
    gaps = coverage.get("missing_names", 0) or coverage.get("extra_names", 0)
    return 0 if result["status"] == "structure_match" and not gaps else 1


if __name__ == "__main__":
    sys.exit(main())