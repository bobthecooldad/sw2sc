"""Compare JSONL reports from compare_delivered.py and reject lost deliveries.

    python compare_delivery_regressions.py baseline.jsonl candidate.jsonl

Both reports must cover the same inputs. A missing or unverified result prevents
the gate from establishing that no regression occurred.
"""
import argparse
import json
import os
from pathlib import Path
import sys


RANK = {"solid_only": 0, "partial": 0, "geometry_mismatch": 0,
        "geometry_verified_dimensions_incomplete": 1, "editable_verified": 2}
GEOMETRY_VERIFIED = {"geometry_verified_dimensions_incomplete", "editable_verified"}


def dimension_evidence(row):
    """Return the decoded and linked parameter identities of a verified delivery."""
    dims = row.get("dimensions")
    if not isinstance(dims, dict):
        return None
    decoded, linked = dims.get("decoded_names"), dims.get("linked")
    if (not isinstance(decoded, list) or not isinstance(linked, list)
            or not all(isinstance(name, str) for name in decoded + linked)):
        return None
    decoded, linked = set(decoded), set(linked)
    if (len(decoded) != dims.get("decoded") or len(linked) != dims.get("retained")
            or not linked <= decoded):
        return None
    return decoded, linked


def read_report(path):
    results = {}
    for line_number, line in enumerate(Path(path).read_text(encoding="utf8").splitlines(), 1):
        if not line.strip():
            continue
        row = json.loads(line)
        if not isinstance(row, dict) or not isinstance(row.get("file"), str) or not row["file"]:
            raise ValueError(f"line {line_number}: missing input path")
        key = os.path.normcase(os.path.abspath(row["file"]))
        if key in results:
            raise ValueError(f"line {line_number}: duplicate input path")
        results[key] = row
    if not results:
        raise ValueError("empty report")
    return results


def compare(before, after):
    lost, gained, unverified = [], [], []
    for key in sorted(before.keys() | after.keys()):
        old, new = before.get(key), after.get(key)
        a = RANK.get(old.get("status")) if old else None
        b = RANK.get(new.get("status")) if new else None
        entry = {"file": key, "baseline": old.get("status") if old else "missing",
                 "candidate": new.get("status") if new else "missing"}
        if a is None or b is None:
            unverified.append(entry)
            continue
        dimension_loss = False
        if old["status"] in GEOMETRY_VERIFIED and new["status"] in GEOMETRY_VERIFIED:
            before_dims, after_dims = dimension_evidence(old), dimension_evidence(new)
            if before_dims is None or after_dims is None:
                unverified.append(dict(entry, reason="dimension identities unavailable"))
                continue
            decoded_lost = sorted(before_dims[0] - after_dims[0])
            linked_lost = sorted(before_dims[1] - after_dims[1])
            if decoded_lost or linked_lost:
                entry.update(decoded_dimensions_lost=decoded_lost, linked_dimensions_lost=linked_lost)
                dimension_loss = True
        if b < a or dimension_loss:
            lost.append(entry)
        elif b > a:
            gained.append(entry)
    return {"lost": lost, "gained": gained, "unverified": unverified}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline")
    parser.add_argument("candidate")
    args = parser.parse_args()
    try:
        result = compare(read_report(args.baseline), read_report(args.candidate))
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    print(json.dumps(result, indent=2))
    return int(bool(result["lost"] or result["unverified"]))


if __name__ == "__main__":
    sys.exit(main())
