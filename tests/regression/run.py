"""Convert the regression parts as the plugin does and compare each result with the baseline.

    python tests/regression/run.py [--update] [--out FOLDER]

Needs the converter built (`cargo build --release -p sw2sc-core --example convert_one` in
plugin/) and SOLIDCRAFT_CLI pointing at solidcraft-cli.

Compared per part: the features delivered (name, type, suppressed), how many sketch dimensions
drive the sketch, what the import report dropped, each body's volume, area, box and centre of
mass, and the volume after each dimension is changed by 10 %. A feature that is moved or turned
changes the box or centre of mass even where the volume stays. --update writes the baseline from
this run; read the differences before committing it. Exit code 1 when anything differs.
"""
from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
import make_parts  # noqa: E402

BASELINE = HERE / "baseline.json"
CONVERTER = ROOT / "plugin" / "target" / "release" / "examples" / ("convert_one.exe" if os.name == "nt" else "convert_one")


def number(x):
    # 6 significant figures, and no -0.0 or rounding noise about zero
    return 0.0 if abs(x) < 1e-6 else float(f"{x:.6g}")


def evaluate(cli, design, change=()):
    args = [cli, "eval", str(design), "--allow-errors"]
    for name, value in change:
        args += ["--param", f"{name}={value}"]
    proc = subprocess.run(args, capture_output=True, timeout=300)
    try:
        return json.loads(proc.stdout.decode("utf-8", "replace"))
    except ValueError:
        raise RuntimeError("SolidCraft could not evaluate: " + proc.stderr.decode("utf-8", "replace")[:400]) from None


def errors_of(report):
    out = [str(s["error"]) for s in report.get("timeline", []) if s.get("error")]
    out += [f"{p.get('name')}: {p['error']}" for p in report.get("params", []) if p.get("error")]
    out += [f"{s.get('name')}: sketch {s['status']}" for s in report.get("sketches", [])
            if s.get("status") not in (None, "solved")]
    return out


def measure(cli, part, folder):
    design_path = folder / f"{part.stem}.solidcraft"
    proc = subprocess.run([str(CONVERTER), str(part), "--design-out", str(design_path)],
                          capture_output=True, text=True, encoding="utf-8", timeout=300,
                          env=dict(os.environ, SOLIDCRAFT_CLI=cli))
    if not design_path.is_file():
        return {"error": (proc.stdout + proc.stderr).strip()[-600:]}
    report = json.loads(proc.stdout)
    design = json.loads(design_path.read_text(encoding="utf-8"))
    measured = evaluate(cli, design_path)
    dimensions = report.get("details", {}).get("sketch_dimensions") or {}
    volume = (measured.get("total") or {}).get("volume_mm3")
    edits = {}
    for p in design.get("params", []):
        if p.get("model") is True:
            changed = evaluate(cli, design_path, [(p["name"], f"({p['expr']}) * 1.1")])
            new = (changed.get("total") or {}).get("volume_mm3")
            edits[p["name"]] = "error" if errors_of(changed) or new is None else number(new)
    return {
        "features": [[f["name"], f["type"], bool(f.get("suppressed"))] for f in design["features"]],
        "dimensions": {"read": dimensions.get("decoded"), "driving": dimensions.get("retained")},
        "dropped": sorted(f"{i['code']}: {i['subject']}" for i in report.get("items", [])
                          if i["severity"] in ("dropped", "degraded")),
        "errors": errors_of(measured),
        "volume_mm3": None if volume is None else number(volume),
        "bodies": [{"closed": b.get("closed"), "volume_mm3": number(b["volume_mm3"]), "area_mm2": number(b["area_mm2"]),
                    "min": [number(v) for v in b["bbox"]["min"]], "max": [number(v) for v in b["bbox"]["max"]],
                    "centre": [number(v) for v in b["center_of_mass"]]} for b in measured.get("bodies", [])],
        "volume_after_edit": edits,
    }


def differences(was, now, at=""):
    """The places where `now` differs from `was`, numbers compared to 1 part in 100 000."""
    if isinstance(was, dict) and isinstance(now, dict):
        return [d for k in sorted(set(was) | set(now))
                for d in differences(was.get(k), now.get(k), f"{at}.{k}" if at else k)]
    if isinstance(was, list) and isinstance(now, list) and len(was) == len(now):
        return [d for i, (a, b) in enumerate(zip(was, now)) for d in differences(a, b, f"{at}[{i}]")]
    numbers = all(isinstance(v, (int, float)) and not isinstance(v, bool) for v in (was, now))
    if numbers and math.isclose(was, now, rel_tol=1e-5, abs_tol=1e-4) or not numbers and was == now:
        return []
    return [f"{at}: was {json.dumps(was)}, now {json.dumps(now)}"]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--update", action="store_true", help="write the baseline from this run")
    parser.add_argument("--out", type=Path, help="keep the parts, designs and results here")
    args = parser.parse_args()
    cli = os.environ.get("SOLIDCRAFT_CLI")
    if not cli or not Path(cli).is_file():
        parser.error("set SOLIDCRAFT_CLI to solidcraft-cli")
    if not CONVERTER.is_file():
        parser.error(f"build the converter first: {CONVERTER} is missing")
    temporary = tempfile.TemporaryDirectory() if not args.out else None
    folder = args.out or Path(temporary.name)
    results = {p.stem: measure(cli, p, folder) for p in make_parts.write(folder)}
    text = json.dumps(results, indent=1, sort_keys=True) + "\n"
    (folder / "results.json").write_text(text, encoding="utf-8")
    if args.update:
        BASELINE.write_text(text, encoding="utf-8")
        print(f"baseline written for {len(results)} parts")
        return 0
    if not BASELINE.is_file():
        print(text)
        print("no baseline yet: record one with --update")
        return 1
    baseline = json.loads(BASELINE.read_text(encoding="utf-8"))
    failed = 0
    for name in sorted(set(baseline) | set(results)):
        found = differences(baseline.get(name), results.get(name))
        failed += bool(found)
        print(f"{'FAIL' if found else 'ok  '} {name}")
        for line in found:
            print("       " + line)
    print(f"{len(results) - failed} of {len(results)} parts match the baseline")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
