"""Bounded SolidCraft checks for placement patterns and joints."""
from __future__ import annotations

import json
import os
import subprocess
import tempfile
import time

from .assembly_math import IDENTITY


class Evaluator:
    """A failed or exhausted check never authorizes changing a placement."""

    def __init__(self, cli, seconds=300, checks=100):
        self.cli = cli
        self.deadline = time.monotonic() + seconds
        self.remaining = checks
        self.tmp = tempfile.TemporaryDirectory(prefix="sw2sc-assembly-")

    def close(self):
        self.tmp.cleanup()

    def _run(self, args):
        left = self.deadline - time.monotonic()
        if not self.cli or left <= 0 or self.remaining <= 0:
            return None
        self.remaining -= 1
        try:
            r = subprocess.run([self.cli, *args], capture_output=True, timeout=min(left, 120))
            return json.loads(r.stdout) if r.returncode == 0 else None
        except (OSError, ValueError, subprocess.TimeoutExpired):
            return None

    def _design(self, design):
        path = os.path.join(self.tmp.name, "assembly.solidcraft")
        with open(path, "w", encoding="utf-8") as f:
            json.dump(design, f, allow_nan=False)
        return path

    def evaluate(self, design):
        if not self.cli or self.remaining <= 0 or time.monotonic() >= self.deadline:
            return None
        try:
            result = self._run(["eval", self._design(design)])
            if not isinstance(result, dict):
                return None
            from .verify import _eval_from
            ev = _eval_from(result)
            bodies = [b for b in result.get("bodies", []) if isinstance(b.get("name"), str)]
            ev["coms"] = [b.get("center_of_mass") for b in bodies]
            ev["boxes"] = [(b["bbox"]["min"] + b["bbox"]["max"]) if b.get("bbox") else None for b in bodies]
            return ev
        except (OSError, ValueError, TypeError, KeyError):
            return None

    def faces(self, design):
        return self.geometry(design, "faces")

    def geometry(self, design, kind):
        if kind not in ("faces", "edges"):
            raise ValueError("unknown geometry query")
        if not self.cli or self.remaining <= 0 or time.monotonic() >= self.deadline:
            return []
        path = self._design(design)
        result = self._run(["eval", path])
        if not isinstance(result, dict):
            return []
        names = [b["name"] for b in result.get("bodies", []) if b.get("name")]
        if not names:
            return []
        script = os.path.join(self.tmp.name, "geometry.json")
        output = os.path.join(self.tmp.name, "geometry-result.json")
        with open(script, "w", encoding="utf-8") as f:
            json.dump({"commands": [{"command": "model." + kind, "params": {"body": n}} for n in names]}, f)
        if os.path.exists(output):
            os.remove(output)
        left = self.deadline - time.monotonic()
        if left <= 0 or self.remaining <= 0:
            return []
        self.remaining -= 1
        try:
            r = subprocess.run([self.cli, "run", script, "--in", path, "--results", "--json-out", output],
                               capture_output=True, timeout=min(left, 120))
            if r.returncode:
                return []
            with open(output, encoding="utf-8") as f:
                results = json.load(f)
            return [item for result in results for item in result.get(kind, [])]
        except (OSError, ValueError, TypeError, subprocess.TimeoutExpired):
            return []


def same_placements(a, b):
    """Compare every body's box and centre, including missing measurements."""
    if not a or not b or a.get("errors") or b.get("errors") or not a.get("coms") or not b.get("coms"):
        return False
    def near(x, y):
        if x is None or y is None:
            return x is None and y is None
        return len(x) == len(y) and all(abs(p - q) < 1e-3 for p, q in zip(x, y))
    for key in ("lo", "hi", "com"):
        if not near(a.get(key), b.get(key)):
            return False
    for key in ("coms", "boxes"):
        x, y = a.get(key, []), b.get(key, [])
        if len(x) != len(y) or not all(near(p, q) for p, q in zip(x, y)):
            return False
    return True


def proxy_design(base, next_id):
    """Small, asymmetric bodies retain component placements and pattern features."""
    d = dict(base)
    features = base.get("features", [])
    components = sorted({f.get("component", 0) for f in features if f.get("type") != "pattern"} - {0})
    out = []
    i = max(next_id, base.get("next_id", 0))
    for cid in components:
        body = f"stand-in {cid}"
        for k, corner in enumerate(((0, 0, 0), (10, 0, 0), (0, 20, 0))):
            f = dict(id=i, name=f"{body}.{k}", suppressed=False, component=cid, type="box",
                     corner=corner, length="1", width="1", height="1", param_names=[])
            if k == 0:
                f.update(operation="new_body", body_names=[body])
            else:
                f.update(operation="join", targets=[body], touching="one_body")
            out.append(f)
            i += 1
    d.update(features=out + [f for f in features if f.get("type") == "pattern"], next_id=i)
    return d


def part_design(base, cid):
    n = base.get("next_id", 1)
    return dict(format=base.get("format", "solidcraft/74"), name="part", units="mm",
                params=base.get("params", []), components=[dict(id=cid, name="part", parent=0)],
                occurrences=[dict(id=n, component=cid, parent=0, name="part:1", transform=IDENTITY, grounded=True)],
                features=[f for f in base.get("features", []) if f.get("component") == cid], next_id=n + 1)
