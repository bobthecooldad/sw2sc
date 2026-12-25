"""Audit the actual Rust delivery against the saved solid and source feature tree.

Build convert_one and dump_step with cargo build --release -p sw2sc-core --examples.
Set CARGO_TARGET_DIR and SOLIDCRAFT_CLI to the matching local build and CLI.
SW2SC_AUDIT_EXAMPLES can point directly to a preserved revision's example binaries.
Each input is reported independently. Any incomplete or unverified delivery exits nonzero.
"""
import argparse
from collections import Counter
from contextlib import nullcontext
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent.parent))
sys.path.insert(0, str(HERE))
from sw2sc import verify  # noqa: E402
from sw2sc.design import param_name  # noqa: E402
from compare_features import collect_paths  # noqa: E402


def structure(design):
    """Check that source features actually occur in the delivered timeline."""
    source = design.get("metadata", {}).get("io.sw2sc.solidworks", {}).get("feature_tree")
    if not isinstance(source, list) or not source:
        return "unverified", ["source feature tree unavailable"]
    features = [f for f in design.get("features", []) if not f.get("suppressed")]
    by_name = {}
    for f in features:
        by_name.setdefault(f.get("name"), set()).add(f.get("type"))
    imports = any(f.get("type") == "import" for f in features)
    source_import = any(f.get("kind") == "import" and f.get("status") == "read" for f in source)
    missing = []
    for f in source:
        kind, name, status = f.get("kind"), f.get("name"), f.get("status")
        if status == "tbd":
            missing.append(f"{name}: {f.get('why') or 'unresolved'}")
        elif status == "read" and kind not in ("import", "sheetrule"):
            targets = {"boss": {"extrude"}, "cut": {"extrude"}, "revolve": {"revolve"}, "revcut": {"revolve"},
                       "plane": {"construction_plane"}, "sweep": {"sweep", "coil"},
                       "sweepcut": {"sweep", "coil"}}.get(kind, {kind})
            if not targets.intersection(by_name.get(name, set())):
                missing.append(f"{name}: {kind} absent from timeline")
    sketches = {f.get("id"): f for f in features if f.get("type") == "sketch"}
    for f in features:
        if f.get("type") not in ("extrude", "revolve", "sweep", "coil"):
            continue
        sk = sketches.get(f.get("sketch"))
        if not sk or not any(not c.get("construction", False) for c in sk.get("sketch", {}).get("curves", [])):
            missing.append(f"{f.get('name')}: profile sketch has no delivered boundary")
    solid_features = [f for f in features if f.get("type") not in ("import", "sketch", "construction_plane", "construction_axis", "construction_point")]
    if imports and not source_import:
        return "solid_only", missing or ["timeline contains an imported solid"]
    if missing:
        return "partial", missing
    if not solid_features:
        return "solid_only", ["no editable solid features in timeline"]
    return "editable", []


def dimension_retention(source_features, design):
    """Count decoded sketch dimensions that drive constraints in the delivered sketch."""
    delivered = {f.get("name"): f for f in design.get("features", [])
                 if f.get("type") == "sketch" and not f.get("suppressed")}
    params = {p.get("name"): p for p in design.get("params", []) if p.get("model")}
    expected, retained, missing = set(), set(), []
    for f in source_features:
        if f.get("kind") != "sketch" or not f.get("sketch"):
            continue
        name = f.get("name")
        constraints = delivered.get(name, {}).get("sketch", {}).get("constraints", [])
        linked = {c.get("param") for c in constraints}
        for dim in f["sketch"].get("dims", []):
            if len(dim) < 3 or not dim[0] or not isinstance(dim[2], (int, float)):
                continue
            parameter = param_name(name, dim[0])
            expected.add(parameter)
            if verify.dimension_is_linked(parameter, params, linked):
                retained.add(parameter)
    missing = sorted(expected - retained)
    return {"decoded": len(expected), "retained": len(retained), "missing": missing,
            "decoded_names": sorted(expected), "linked": sorted(retained)}


def source_tree_agrees(source_features, design):
    """Cross-check the delivered metadata against a fresh read of the source file."""
    if not isinstance(source_features, list) or not source_features:
        return ["source feature tree unavailable"]
    summary = design.get("metadata", {}).get("io.sw2sc.solidworks", {}).get("feature_tree")
    if not isinstance(summary, list):
        return ["delivered feature summary unavailable"]
    expected = Counter((f.get("name"), f.get("kind")) for f in source_features)
    reported = Counter((f.get("name"), f.get("kind")) for f in summary)
    missing = [f"{name}: source {kind} absent from delivered summary" for (name, kind), count in (expected - reported).items()]
    for f in source_features:
        if f.get("kind") == "absorbed":
            continue
        sketch = f.get("sketch") or {}
        if (f.get("kind") == "tbd" or f.get("reason") or
                (f.get("kind") == "sketch" and (not sketch.get("planes") or sketch.get("problems")))):
            missing.append(f"{f.get('name')}: source feature remains unresolved")
    return missing


def profile_links(source_features, design):
    """Check each delivered solid feature uses the sketch recorded for it in the source."""
    features = [f for f in design.get("features", []) if not f.get("suppressed")]
    sketches = {f.get("id"): f.get("name") for f in features if f.get("type") == "sketch"}
    targets = {"boss": {"extrude"}, "cut": {"extrude"}, "revolve": {"revolve"},
               "revcut": {"revolve"}, "sweep": {"sweep", "coil"}, "sweepcut": {"sweep", "coil"}}
    missing = []
    for source in source_features:
        kind, name = source.get("kind"), source.get("name")
        if kind not in targets:
            continue
        profile = source.get("profile")
        matches = [f for f in features if f.get("name") == name and f.get("type") in targets[kind]]
        if not profile or len(matches) != 1 or sketches.get(matches[0].get("sketch")) != profile:
            missing.append(f"{name}: delivered profile does not match the source sketch")
    return missing


def read_delivery(path):
    """Read a host-exported SolidCraft document or plain design JSON."""
    if zipfile.is_zipfile(path):
        with zipfile.ZipFile(path) as archive:
            return json.loads(archive.read("document.json"))
    return json.loads(Path(path).read_text(encoding="utf-8"))


def run_case(path, exe, cli, directory, timeout, delivery=None):
    env = dict(os.environ, SOLIDCRAFT_CLI=cli)
    delivered = directory / "delivered.solidcraft"
    if delivery:
        design = read_delivery(delivery)
        delivered.write_text(json.dumps(design), encoding="utf-8")
    else:
        proc = subprocess.run([exe / "convert_one.exe", str(path), "--design-out", str(delivered)],
                              capture_output=True, text=True, encoding="utf-8", env=env, timeout=timeout)
        if proc.returncode or not delivered.exists():
            return {"status": "error", "details": [f"converter exit {proc.returncode}", proc.stderr[-500:], proc.stdout[-500:]]}
        design = read_delivery(delivered)
    status, missing = structure(design)
    if status != "editable":
        return {"status": status, "details": missing}
    proc = subprocess.run([exe / "dump_step.exe", directory, str(path)], capture_output=True, text=True,
                          encoding="utf-8", env=env, timeout=timeout)
    step = directory / "0.step"
    if proc.returncode or not step.exists():
        return {"status": "unverified", "details": ["reference solid could not be read"]}
    reference = {"format": "solidcraft/28", "name": "Reference", "units": "mm", "params": [], "next_id": 2,
                 "features": [{"id": 1, "name": "Reference", "type": "import", "suppressed": False,
                               "file": "reference.step", "step": step.read_text(encoding="utf-8")}]}
    ref = directory / "reference.solidcraft"
    ref.write_text(json.dumps(reference), encoding="utf-8")
    proc = subprocess.run([exe / "dump_features.exe", str(path)], capture_output=True, text=True,
                          encoding="utf-8", env=env, timeout=timeout)
    if proc.returncode:
        return {"status": "unverified", "details": ["decoded dimensions could not be inspected"]}
    source = json.loads(proc.stdout)["features"]
    agreement = source_tree_agrees(source, design)
    if agreement:
        return {"status": "partial", "details": agreement}
    links = profile_links(source, design)
    if links:
        return {"status": "partial", "details": links}
    evidence = verify.shape_evidence(cli, str(ref), str(delivered))
    if evidence == "mismatch":
        return {"status": "geometry_mismatch", "details": ["delivered timeline failed two-way shape verification"]}
    if evidence != "boolean_match":
        return {"status": "unverified", "details": [f"two-way boolean verification unavailable ({evidence})"]}
    dimensions = dimension_retention(source, design)
    status = "geometry_verified_dimensions_incomplete" if dimensions["missing"] else "editable_verified"
    return {"status": status, "details": [], "dimensions": dimensions}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="+")
    parser.add_argument("--timeout", type=float, default=660)
    parser.add_argument("--delivery", help="audit an actual host .sc document or design JSON for one input part")
    parser.add_argument("--jsonl", type=Path, help="write per-input results for a before/after regression gate")
    args = parser.parse_args()
    exe = (Path(os.environ["SW2SC_AUDIT_EXAMPLES"]) if os.environ.get("SW2SC_AUDIT_EXAMPLES") else
           Path(os.environ.get("CARGO_TARGET_DIR", HERE.parent / "target")) / "release" / "examples")
    cli = os.environ.get("SOLIDCRAFT_CLI") or verify.find_cli()
    if not cli:
        parser.error("solidcraft-cli was not found")
    paths = collect_paths(args.paths)
    if not paths:
        parser.error("no part files found")
    if args.delivery and len(paths) != 1:
        parser.error("--delivery requires exactly one input part")
    failed = 0
    with (args.jsonl.open("w", encoding="utf8") if args.jsonl else nullcontext(None)) as report:
        for path in paths:
            try:
                with tempfile.TemporaryDirectory(prefix="sw2sc-audit-") as tmp:
                    result = run_case(Path(path), exe, cli, Path(tmp), args.timeout, args.delivery)
            except (OSError, ValueError, subprocess.TimeoutExpired) as exc:
                result = {"status": "unverified", "details": [str(exc)]}
            line = json.dumps(dict(result, file=path), ensure_ascii=True)
            print(line, flush=True)
            if report:
                report.write(line + "\n")
                report.flush()
            failed += result["status"] != "editable_verified"
    print(f"files {len(paths)} verified {len(paths) - failed} unverified {failed}")
    return int(bool(failed))


if __name__ == "__main__":
    sys.exit(main())
