"""Compare default writer output on fully decoded parts. Agreement does not verify geometry.

Use compare_delivered.py to check the delivered feature tree and reference solid.
"""
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(os.path.dirname(HERE)))
sys.path.insert(0, HERE)
from sw2sc import features, verify  # noqa: E402
from sw2sc.swfile import SwFile, SwFormatError  # noqa: E402
from compare_features import collect_paths, diff  # noqa: E402

EXE = os.environ.get("SW2SC_DUMP_DESIGNS") or os.path.join(
    os.environ.get("CARGO_TARGET_DIR", os.path.join(os.path.dirname(HERE), "target")),
    os.environ.get("PROFILE", "debug"), "examples", "dump_designs.exe" if os.name == "nt" else "dump_designs")


def main():
    roots = sys.argv[1:]
    if not roots:
        raise SystemExit("Pass at least one part file or directory.")
    files = collect_paths(roots)
    bad = n = unreadable = 0
    for i in range(0, len(files), 40):
        batch = files[i:i + 40]
        out = subprocess.run([EXE] + batch, capture_output=True, text=True, encoding="utf-8")
        if out.returncode:
            raise RuntimeError("Rust design dump failed: " + out.stderr[-1500:])
        rust = {}
        for line in out.stdout.splitlines():
            d = json.loads(line)
            rust[d["file"]] = d
        for p in batch:
            if p not in rust:
                raise RuntimeError("Rust design dump omitted an input")
            r = rust[p].get("design")
            try:
                sw = SwFile(p)
            except SwFormatError as exc:
                if r is None and "not a recognised SolidWorks file" in str(exc):
                    unreadable += 1
                    continue
                d = "Python rejected input: " + str(exc)
            else:
                try:
                    fs = features.read(sw)
                    py = None
                    if fs and verify.fully_decoded(fs):
                        name = os.path.splitext(os.path.basename(p))[0]
                        py = json.loads(json.dumps(features.design(name, fs, {}, None, True, {})))
                        n += 1
                    # STEP numbers may round differently. Compare the entity sequence here.
                    # Geometric equivalence requires a separate solid comparison.
                    for dd in (py, r):
                        for g in (dd or {}).get("features", []):
                            if isinstance(g.get("step"), str):
                                g["step"] = [ln.split("(")[0] for ln in g["step"].splitlines()]
                    d = diff(py, r, "")
                except Exception as exc:  # noqa: BLE001
                    d = "Python design error: " + type(exc).__name__ + ": " + str(exc)
            if d:
                bad += 1
                if bad <= 12:
                    print("DIFF", os.path.basename(p), d[:500], flush=True)
        print("compared", min(i + 40, len(files)), "of", len(files), flush=True)
    print("files", len(files), "designs compared", n, "differ", bad, "both unreadable", unreadable,
          "(writer parity only, geometry unverified)")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
