"""Shared steps for the checks that open a delivered model: run the converter, read the source
feature tree, get the saved solid, and evaluate a design.

Build the example programs first: cargo build --release -p sw2sc-core --examples. SOLIDCRAFT_CLI,
CARGO_TARGET_DIR and SW2SC_AUDIT_EXAMPLES are honoured as in compare_delivered.py.
"""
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
from compare_features import collect_paths  # noqa: E402

REFERENCE_NAME = "SavedSolid"


class CheckError(Exception):
    """The check could not be made. It says nothing about the model, so it is never a pass."""


def example(name):
    folder = (Path(os.environ["SW2SC_AUDIT_EXAMPLES"]) if os.environ.get("SW2SC_AUDIT_EXAMPLES") else
              Path(os.environ.get("CARGO_TARGET_DIR", HERE.parent / "target")) / "release" / "examples")
    return str(folder / (name + (".exe" if os.name == "nt" else "")))


def _program(args, timeout):
    proc = subprocess.run([str(a) for a in args], capture_output=True, text=True, encoding="utf-8", timeout=timeout)
    if proc.returncode:
        raise CheckError(f"{Path(args[0]).stem} exit {proc.returncode}: {proc.stderr[-400:].strip()}")
    return proc.stdout


def convert(part, folder, timeout=660):
    out = Path(folder) / "delivered.solidcraft"
    _program([example("convert_one"), part, "--design-out", out], timeout)
    return read_design(out)


def source_features(part, timeout=660):
    return json.loads(_program([example("dump_features"), part], timeout))["features"]


def saved_solid(part, folder, timeout=660):
    """The part's own solid as a design holding nothing but an import."""
    _program([example("dump_step"), folder, part], timeout)
    step = Path(folder) / "0.step"
    if not step.exists():
        raise CheckError("the saved solid could not be read")
    return import_design(step.read_text(encoding="utf-8"))


def import_design(step):
    return {"format": "solidcraft/28", "name": REFERENCE_NAME, "units": "mm", "params": [], "next_id": 2,
            "features": [{"id": 1, "name": REFERENCE_NAME, "type": "import", "suppressed": False,
                          "file": "reference.step", "step": step}]}


def read_design(path):
    """Read a host-exported SolidCraft document or plain design JSON."""
    if zipfile.is_zipfile(path):
        with zipfile.ZipFile(path) as archive:
            design = json.loads(archive.read("document.json"))
            # (an imported solid is a file of its own there, named by the feature)
            for feature in design.get("design", design).get("features", []):
                if "step_blob" in feature:
                    feature["step"] = archive.read(feature.pop("step_blob")).decode("utf-8")
            return design
    return json.loads(Path(path).read_text(encoding="utf-8"))


def write_design(path, design):
    Path(path).write_text(json.dumps(design), encoding="utf-8")
    return str(path)


def evaluate(cli, path, changes=None, timeout=180):
    """The CLI's report on a design, optionally with parameters changed. A failed feature is in the
    report's timeline and is for the caller to judge."""
    args = [cli, "eval", str(path), "--allow-errors"]
    for name, expr in (changes or {}).items():
        args += ["--param", f"{name}={expr}"]
    proc = subprocess.run(args, capture_output=True, timeout=timeout)
    try:
        return json.loads(proc.stdout.decode("utf-8", "replace"))
    except ValueError:
        raise CheckError("not evaluated: " + proc.stderr.decode("utf-8", "replace").strip()[:400]) from None


def problems(report):
    """What a report says is wrong with the model it measured."""
    out = [str(s["error"]) for s in report.get("timeline", []) if s.get("error")]
    out += [f"{p.get('name')}: {p['error']}" for p in report.get("params", []) if p.get("error")]
    out += [f"{s.get('name')}: sketch {s['status']}" for s in report.get("sketches", [])
            if s.get("status") not in (None, "solved")]
    return out


def arguments(description):
    import argparse
    parser = argparse.ArgumentParser(description=description, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("paths", nargs="+", help="SolidWorks part files or folders")
    parser.add_argument("--delivery", help="check this .sc document or design JSON for the one part given")
    parser.add_argument("--jsonl", type=Path, help="also write the per-part results here")
    parser.add_argument("--jobs", type=int, default=max(1, min(4, (os.cpu_count() or 2) - 1)))
    return parser


def run(parser, args, check):
    """Run `check(part, cli, folder, args)` on every part; anything but "verified" fails."""
    cli = verify.find_cli()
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
                with tempfile.TemporaryDirectory(prefix="sw2sc-check-") as tmp:
                    result = check(path, cli, Path(tmp), args)
            except (CheckError, OSError, ValueError, KeyError, subprocess.TimeoutExpired) as exc:
                result = {"status": "unverified", "details": [f"{type(exc).__name__}: {exc}"]}
            line = json.dumps(dict(result, file=path), ensure_ascii=True)
            print(line, flush=True)
            if report:
                report.write(line + "\n")
                report.flush()
            failed += result["status"] != "verified"
    print(f"files {len(paths)} verified {len(paths) - failed} not verified {failed}")
    return int(bool(failed))
