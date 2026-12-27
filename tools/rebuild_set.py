"""Rebuild every part in a folder (or list) from its feature tree, in parallel, and say which
match the part's own solid; with a baseline, which matched before and don't now.

    python tools/rebuild_set.py PARTS... [--jobs 20] [--timeout 900] [--out results.json] [--baseline old.json] [--images [DIR]]
    python tools/rebuild_set.py --worker PART [--images DIR]   # one part, one JSON line on stdout

PARTS are files, folders (searched for .sldprt) or text files listing one path per line. Every
part runs in its own child process killed past --timeout seconds (or the memory ceiling), 20 at
a time by default, so one wedged part can never stall the run; results are appended to --out
as they finish. Exit code 1 when a part that matched in the baseline doesn't match now.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from part_runner import run_parts  # noqa: E402


def parts_of(items: list[str]) -> list[str]:
    out = []
    for it in items:
        if os.path.isdir(it):
            for r, _d, fs in os.walk(it):
                out += [os.path.join(r, f) for f in fs if f.lower().endswith(".sldprt")]
        elif it.lower().endswith(".sldprt"):
            out.append(it)
        else:
            out += [ln.strip() for ln in open(it, encoding="utf-8") if ln.strip().lower().endswith(".sldprt")]
    return sorted(set(out))


def one(path: str, images=None) -> dict:
    sys.path.insert(0, ROOT)
    from sw2sc import features, solidcraft, verify
    from sw2sc.swfile import SwFile
    t = time.time()
    try:
        feats = features.read(SwFile(path))
        ref, _ = solidcraft.convert(path, feature_tree=False)
        res = None
        d = None
        # a file whose own solid the kernel cannot measure has nothing to match against: say so
        # instead of spending a rebuild on it (9 corpus parts import bodies that aren't in the file)
        if ref is None:
            res = {"match": False, "status": "no solid"}
        else:
            import json as _json
            import tempfile as _tf
            _fd, q = _tf.mkstemp(suffix=".solidcraft")
            try:
                with os.fdopen(_fd, "w", encoding="utf-8") as fh:
                    _json.dump(ref, fh)
                rr = verify.evaluate(verify.find_cli(), q)
            finally:
                os.unlink(q)
            if not rr or (not rr.get("volume") and not rr.get("area")):
                res = {"match": False, "status": "no solid"}
        if res is None:
            d = verify.rebuild(feats, ref, "t") if feats else None
            res = {"match": bool(d)}
        if d and images:
            from render_compare import render_part
            res["image"] = render_part(path, images, built=d, reference=ref)
        elif images:
            from render_compare import discard_stale
            discard_stale(path, images)
    except Exception as e:  # noqa: BLE001
        res = {"match": False, "error": f"{type(e).__name__}: {e}"[:300]}
        if images:
            from render_compare import discard_stale
            discard_stale(path, images)
    res.update(file=path, seconds=round(time.time() - t, 1))
    return res


def compare_results(before: list[dict], after: list[dict]) -> tuple[list[str], list[str], list[str]]:
    """Separate confirmed changes from baseline matches without a completed check."""
    def identity(path):
        return os.path.normcase(os.path.abspath(path))
    previous = {identity(r["file"]): r for r in before}
    current = {identity(r["file"]): r for r in after}
    lost, gained, unverified = [], [], []
    for name, old in previous.items():
        new = current.get(name)
        if old.get("match"):
            if new is None or new.get("error") or new.get("status") == "no solid":
                unverified.append(name)
            elif not new.get("match"):
                lost.append(name)
        elif new and not new.get("error") and new.get("match"):
            gained.append(name)
    gained.extend(name for name, new in current.items()
                  if name not in previous and not new.get("error") and new.get("match"))
    return sorted(lost), sorted(gained), sorted(unverified)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("parts", nargs="*")
    ap.add_argument("--worker", metavar="PART", help="internal: rebuild one part, print one JSON line")
    ap.add_argument("--jobs", type=int, default=20)
    ap.add_argument("--timeout", type=int, default=900, help="seconds a single part may take before it is killed")
    ap.add_argument("--memory-mb", type=int, default=8192)
    ap.add_argument("--out")
    ap.add_argument("--baseline")
    ap.add_argument("--images", nargs="?", const=os.path.join("out", "check-images"))
    a = ap.parse_args(argv)
    if a.worker:
        print(json.dumps(one(a.worker, a.images), default=str))
        return 0
    paths = parts_of(a.parts)
    if not paths:
        print("no parts")
        return 0
    jsonl = (a.out + ".jsonl") if a.out else None
    cmd = [sys.executable, os.path.abspath(__file__), "--worker"]
    if a.images:
        cmd += ["--images", a.images]
    results, bad = run_parts(paths, lambda p: cmd + [p], jobs=a.jobs, timeout=a.timeout,
                             memory_mb=a.memory_mb, out=jsonl)
    for r in results:
        state = "ERROR" if r.get("error") else "MATCH" if r.get("match") else "no   "
        print(f"{r['seconds']:6.0f}s {state} {os.path.basename(r['file'])}"
              + (f"  ({r['error']})" if r.get("error") else ""))
    nosolid = [r for r in results if r.get("status") == "no solid"]
    n = sum(bool(r.get("match")) for r in results)
    print(f"{n} of {len(results)} rebuild ({bad} errored or timed out, "
          f"{len(nosolid)} with no solid in the file)")
    if nosolid:
        print("no solid in file: " + ", ".join(sorted(os.path.basename(r["file"]) for r in nosolid)))
    if a.out:
        json.dump(results, open(a.out, "w", encoding="utf-8"), indent=1)
    lost, unverified = [], []
    if a.baseline and os.path.exists(a.baseline):
        with open(a.baseline, encoding="utf-8") as fh:
            lost, gained, unverified = compare_results(json.load(fh), results)
        print(f"against the baseline: {len(gained)} more, {len(lost)} lost, {len(unverified)} unverified"
              + (f"; lost: {', '.join(lost)}" if lost else "")
              + (f"; unverified: {', '.join(unverified)}" if unverified else ""))
    return 1 if lost or unverified else 0


if __name__ == "__main__":
    sys.exit(main())
