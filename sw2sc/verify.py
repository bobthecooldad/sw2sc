"""Check a part's rebuilt feature tree against the solid SolidWorks saved (F-006).

The feature tree read by sw2sc.features is written as SolidCraft features and evaluated with
solidcraft-cli; it is used only when its volume, surface area and bounding box match the part's
own solid (converted as an import) within 0.1 %. Two-way geometric differences and volume gaps
must fit the shape tolerance. When a boolean is unavailable, position-sensitive face measurements
provide approximate evidence. A measured mismatch is never overridden. What the file leaves open, an extrude's direction or which of two
plane references a sketch uses, is settled by trying the candidates the file gives and keeping
the one that matches.
"""
from __future__ import annotations

import hashlib
import glob
import itertools
import json
import math
import os
import shutil
import subprocess
import tempfile

from . import features
from . import left_out as _left_out
from .design import _both_ways_spans

REL = 1e-3
SHAPE_REL = 1e-5
MAX_TRIES = 120
TIME_BUDGET = int(os.environ.get("SW2SC_TIME_BUDGET", "300"))   # seconds a part's rebuild search may take; past it the part keeps its solid
_deadline = [float("inf")]
# The user asked for the tree as far as it builds, rather than the imported solid, where the
# rebuild fails (`--keep-tree`; Rust: `search::Partial`). `at`: the furthest the search got.
KEEP = {"on": False, "at": -1, "best": None, "partial": None}
# the share of the time the search has where a partial tree is wanted: the rest builds it
PARTIAL_SEARCH_SHARE = 0.65
# Why a rebuild's search died at each feature (rebuild_triage reports it): feature name -> reason.
# STOPS records a branch that ended with nothing to try on (no candidate edges, a pending the
# writer never resolved, every way of an extrude dead); PRUNES the box and volume checks that
# threw a partial build away. A tool clears both per part; the first reason wins.
STOPS: dict = {}
PRUNES: dict = {}


def stop(name: str, why: str) -> None:
    """Record why the search had no way on past feature `name`. Diagnostics only."""
    STOPS.setdefault(name, why[:200])


def prune(name: str, why: str) -> None:
    PRUNES.setdefault(name, why[:200])
# the box check's two passes: strict first; a second pass lets a partial build lie outside the
# part's box when a cut still to come could trim it, only where the first pass found nothing and
# that check stopped such a build (an imported blank wider than the part)
_box = {"relax": False, "blocked": False}
# profiles the kernel found no closed region in (`_profile_key`), the extrusions some way of whose
# profile did not fail so, and one no way of whose profile closes: that constraint mode can't make
# the part, whatever is built before it
_shut = {"unclosed": set(), "by_curves": set(), "closed": set(), "hopeless": None}


# how far the search got and what SolidCraft said of each feature (`_refused_round`): the errors by
# message and how often it built; when a search at a round it always refuses stops, and the rounds
# this search leaves out (name, SolidCraft's message; see `left_out`)
_REFUSED: dict = {"fails": {}, "deepest": -1, "deep_at": 0.0, "until": float("inf"), "patience": 0.0, "left": [],
                  "sets": {}, "feats": []}


def left_out() -> list:
    """The rounds and chamfers the design `rebuild` gave last keeps suppressed because SolidCraft
    can't build them (name, SolidCraft's message): it is the part but for those, never a match."""
    return list(_PLACED.get("left_out", []))


def _refused_round():
    """The round or chamfer the search got no further than because SolidCraft refused it every way
    it was tried, and its message (`left_out.refusal`; another edge set may be no edge to round)."""
    feats, at = _REFUSED["feats"], _REFUSED["deepest"]
    f = feats[at] if 0 <= at < len(feats) else None
    if f is None or f.kind not in ("fillet", "chamfer") or f.full_round or any(n == f.name for n, _m in _REFUSED["left"]):
        return None
    errors, built = _REFUSED["fails"].get(f.name, ({}, 0))
    refused = [m for m in errors if _left_out.refusal(m)]
    if built or not refused:
        return None
    return f.name, min(refused, key=lambda m: (-errors[m], m))


def _refused_over() -> bool:
    """Whether the search is at a round SolidCraft refuses every time and has had its share."""
    now = __import__("time").time()
    return now > _REFUSED["until"] and now > _REFUSED["deep_at"] + _REFUSED["patience"] \
        and len(_REFUSED["left"]) < _left_out.MAX_LEFT_OUT and _refused_round() is not None


def find_cli() -> str | None:
    """Find the configured CLI, a portable release, the app's CLI, or a checkout build."""
    env = os.environ.get("SOLIDCRAFT_CLI")
    if env and os.path.isfile(env):
        return env
    found = []
    releases = os.environ.get("SOLIDCRAFT_RELEASES", r"C:\dev\solidcraft-tools")
    portable = [p for p in glob.glob(os.path.join(releases, "*", "extracted", "solidcraft-cli-*", "solidcraft-cli*"))
                if os.path.basename(p).lower() in ("solidcraft-cli", "solidcraft-cli.exe")
                and os.path.isfile(os.path.join(os.path.dirname(p), "solidcraft-cli.release.json"))]
    for c in (*portable, shutil.which("solidcraft-cli"),
              os.path.join(os.path.dirname(shutil.which("solidcraft") or ""), "solidcraft-cli.exe"),
              os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), "SolidCraft", "solidcraft-cli.exe"),
              r"C:\dev\solidcraft\target\release\solidcraft-cli.exe"):
        if c and os.path.isfile(c) and os.path.normcase(os.path.abspath(c)) not in [os.path.normcase(os.path.abspath(f)) for f in found]:
            found.append(c)
    if not found:
        return None
    return max(found, key=_cli_rank)


_KERNEL_CACHE: dict = {}


def _own_checkout(cli: str) -> str | None:
    """The checkout the CLI itself was built in (`<checkout>/target/release/solidcraft-cli`),
    or None for a copy installed elsewhere (the SolidCraft app)."""
    root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(cli))))
    return root if os.path.isfile(os.path.join(root, "Cargo.toml")) else None


def _same_checkout(a: str | None, b: str | None) -> bool:
    return bool(a and b and os.path.normcase(os.path.realpath(a)) == os.path.normcase(os.path.realpath(b)))


def _release_matches(cli: str, src: str, version: tuple, expected: tuple | None,
                     commit: str | None) -> str | None:
    """Check a locally recorded official release against the binary and checkout tag."""
    if not commit or not expected or version != expected or version == (0,):
        return None
    tag = "v" + fmt_version(version)
    manifest = os.path.join(os.path.dirname(os.path.abspath(cli)), "solidcraft-cli.release.json")
    try:
        with open(manifest, encoding="utf-8") as fh:
            release = json.load(fh)
        if (release.get("version") != fmt_version(version) or release.get("tag") != tag
                or release.get("commit") != commit
                or release.get("release_url") != f"https://github.com/tangency-labs/solidcraft/releases/tag/{tag}"):
            return None
        digest = hashlib.sha256()
        with open(cli, "rb") as fh:
            for chunk in iter(lambda: fh.read(1024 * 1024), b""):
                digest.update(chunk)
        if release.get("cli_sha256") != digest.hexdigest():
            return None
        result = subprocess.run(["git", "-C", src, "rev-parse", "--verify", f"{tag}^{{commit}}"],
                                capture_output=True, timeout=30)
        if result.returncode or result.stdout.decode("ascii", "replace").strip() != commit:
            return None
        dirty = subprocess.run(["git", "-C", src, "status", "--porcelain", "--untracked-files=normal"],
                               capture_output=True, timeout=30)
        if dirty.returncode or dirty.stdout.strip():
            return None
    except (OSError, ValueError, TypeError, AttributeError, subprocess.TimeoutExpired):
        return None
    return tag


def _cli_rank(cli: str) -> tuple:
    """Prefer the checkout's version, then the newest version and its own build."""
    try:
        mtime = os.path.getmtime(cli)
    except OSError:
        mtime = 0.0
    version = cli_version(cli)
    src = checkout_dir() or checkout_dir(cli)
    expected = checkout_version(src) if src else None
    matches = bool(expected and version != (0,) and version == expected)
    return (matches, version, _same_checkout(_own_checkout(cli), src), mtime)


def _parse_version(text: str) -> tuple:
    """The release numbers of each dotted part, stopping at the suffix that follows them:
    "0.47.0-nightly.20261123.157.1" -> (0, 47, 0), "solidcraft-cli 0.44.1" -> (0, 44, 1). A
    nightly of today's main therefore compares equal to the release in its Cargo.toml, and the
    build time against the checkout's last commit is what tells them apart."""
    import re
    word = next((w for w in text.split() if re.match(r"\d", w)), "")
    nums = []
    for part in word.split("."):
        m = re.match(r"(\d+)(.*)", part)
        if not m:
            break
        nums.append(int(m.group(1)))
        if m.group(2):   # "0-nightly": the release ends here
            break
    return tuple(nums)


def fmt_version(v: tuple) -> str:
    return ".".join(str(x) for x in v) if v else "unknown"


_VERSION_CACHE: dict = {}


def cli_version(cli: str) -> tuple:
    """solidcraft-cli's version (`--version` prints e.g. "solidcraft-cli 0.44.1", and a nightly
    build "0.47.0-nightly.20261123.157.1"): the leading numbers of each dotted part, so a
    suffix doesn't send the newest build below an older release; (0,) if unknown. Cached by the
    binary's modification time, so a fresh build is read again."""
    try:
        key = (os.path.abspath(cli), os.path.getmtime(cli) if os.path.isfile(cli) else None)
    except OSError:
        key = (cli, None)
    if key in _VERSION_CACHE:
        return _VERSION_CACHE[key]
    try:
        out = subprocess.run([cli, "--version"], capture_output=True, timeout=30).stdout.decode("utf-8", "replace")
        v = _parse_version(out) or (0,)
    except (OSError, subprocess.TimeoutExpired, ValueError, IndexError):
        v = (0,)
    _VERSION_CACHE[key] = v
    return v


def checkout_dir(cli: str | None = None) -> str | None:
    """The SolidCraft source a CLI should have been built from: SOLIDCRAFT_SRC, the checkout the
    CLI sits in (`<checkout>/target/release/solidcraft-cli.exe`), or a checkout at
    C:\\dev\\solidcraft. None when there is no source on this machine to compare with."""
    env = os.environ.get("SOLIDCRAFT_SRC")
    if env and os.path.isfile(os.path.join(env, "Cargo.toml")):
        return env
    if cli:
        root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(cli))))
        if os.path.isfile(os.path.join(root, "Cargo.toml")):
            return root
    for c in (r"C:\dev\solidcraft",):
        if os.path.isfile(os.path.join(c, "Cargo.toml")):
            return c
    return None


def checkout_version(src: str) -> tuple | None:
    """The version in the checkout's Cargo.toml (`[workspace.package] version = "0.47.0"`)."""
    import re
    try:
        with open(os.path.join(src, "Cargo.toml"), encoding="utf-8", errors="replace") as fh:
            for line in fh:
                m = re.match(r'\s*version\s*=\s*"([^"]+)"', line)
                if m:
                    return _parse_version(m.group(1))
    except OSError:
        pass
    return None


def checkout_commit(src: str) -> tuple[str | None, float | None]:
    """The checkout's HEAD: (sha, committer time as epoch seconds), or (None, None) without git."""
    import datetime
    try:
        r = subprocess.run(["git", "-C", src, "log", "-1", "--format=%H %cI"], capture_output=True, timeout=30)
        sha, when = r.stdout.decode("utf-8", "replace").split()
        return sha, datetime.datetime.fromisoformat(when.replace("Z", "+00:00")).timestamp()
    except (OSError, subprocess.TimeoutExpired, ValueError, IndexError):
        return None, None


def kernel_status(cli: str | None = None) -> dict:
    """Whether the solidcraft-cli a rebuild uses is the one the checkout would build: its version
    against the checkout's, and the binary's build time against the checkout's last commit. A
    result measured on a stale kernel means nothing for the code in the checkout, so the check
    tools record this and warn (F-006). Cached by the binary's modification time."""
    import time
    cli = cli if cli is not None else find_cli()
    try:
        key = (cli, os.path.getmtime(cli) if cli and os.path.isfile(cli) else None)
    except OSError:
        key = (cli, None)
    if key in _KERNEL_CACHE:
        return _KERNEL_CACHE[key]
    st = _kernel_status(cli)
    _KERNEL_CACHE[key] = st
    return st


def _kernel_status(cli: str | None) -> dict:
    import time
    st = {"cli": cli, "version": cli_version(cli) if cli else (0,), "checkout": None,
          "checkout_version": None, "commit": None, "commit_time": None, "stale": False, "why": ""}
    src = checkout_dir(cli)
    st["checkout"] = src
    if not src:
        st["why"] = "no SolidCraft checkout on this machine to compare with"
        return st
    st["checkout_version"] = checkout_version(src)
    st["commit"], st["commit_time"] = checkout_commit(src)
    if not cli:
        st.update(stale=True, why="no solidcraft-cli found")
        return st
    if _own_checkout(cli) is None:
        release = _release_matches(cli, src, st["version"], st["checkout_version"], st["commit"])
        if release:
            st.update(release=release, why=f"verified release {release} matches the checkout tag")
        else:
            # An unverified installed copy can report the same version as the checkout.
            st.update(stale=True, why=f"the CLI is an unverified installed copy ({fmt_version(st['version'])}), "
                                     f"not a build of {src}" +
                                     (f" ({fmt_version(st['checkout_version'])})" if st["checkout_version"] else ""))
    elif not _same_checkout(_own_checkout(cli), src):
        st.update(stale=True, why=f"the CLI is a build of a different checkout ({_own_checkout(cli)}), "
                                 f"not {src}")
    elif st["checkout_version"] and st["version"] != st["checkout_version"]:
        st.update(stale=True, why=f"the CLI is {fmt_version(st['version'])}, the checkout "
                                 f"{fmt_version(st['checkout_version'])}")
    elif st["commit_time"] and os.path.isfile(cli) and os.path.getmtime(cli) < st["commit_time"] - 60:
        built = time.strftime("%Y-%m-%d %H:%M", time.localtime(os.path.getmtime(cli)))
        last = time.strftime("%Y-%m-%d %H:%M", time.localtime(st["commit_time"]))
        st.update(stale=True, why=f"the CLI was built {built}, before the checkout's last commit ({last})")
    return st


def kernel_line(st: dict) -> str:
    """The kernel status as one line for a report: which CLI, from which checkout and commit,
    and a STALE reason when there is one."""
    import time
    if not st.get("cli"):
        return "solidcraft-cli: none found, so no rebuild can be checked"
    s = f"solidcraft-cli {fmt_version(st['version'])} at {st['cli']}"
    if st.get("release"):
        s += f" (verified release {st['release']})"
    if st.get("checkout"):
        s += f" (checkout {st['checkout']}"
        if st.get("commit"):
            s += f", commit {st['commit'][:9]}"
            if st.get("commit_time"):
                s += " of " + time.strftime("%Y-%m-%d %H:%M", time.localtime(st["commit_time"]))
        s += ")"
    if st.get("stale"):
        s += (f" STALE: {st['why']} - use the matching official release or build the checkout"
              " (cargo build --release -p solidcraft-cli)")
    return s


def past_deadline() -> bool:
    """Whether a rebuild's time budget has run out (always False outside a rebuild)."""
    import time
    return time.time() > _deadline[0]


def _eval_from(d: dict) -> dict:
    """Read the same aggregate measurements as Rust's eval_from."""
    t = d.get("total") or {}
    bodies = d.get("bodies") or []
    boxes = [bd.get("bbox") for bd in bodies if bd.get("bbox")]
    lo = [min(bx["min"][k] for bx in boxes) for k in range(3)] if boxes else None
    hi = [max(bx["max"][k] for bx in boxes) for k in range(3)] if boxes else None
    errors = [step.get("error") for step in d.get("timeline", []) if step.get("error")]
    centres = [bd for bd in bodies if bd.get("center_of_mass") is not None and len(bd["center_of_mass"]) == 3]
    weighed = [bd for bd in centres if (bd.get("volume_mm3") or 0) > 0]
    volume = sum(bd["volume_mm3"] for bd in weighed)
    com = ([sum(bd["center_of_mass"][k] * bd["volume_mm3"] for bd in weighed) / volume for k in range(3)]
           if volume else centres[0]["center_of_mass"] if centres else None)
    return {"volume": t.get("volume_mm3"), "area": t.get("area_mm2"), "lo": lo, "hi": hi, "errors": errors,
            "com": com, "bodies": [bd["name"] for bd in bodies if isinstance(bd.get("name"), str)]}


def evaluate(cli: str, path: str) -> dict | None:
    # A rebuild's deadline also applies to evaluations made after the search stops.
    if past_deadline():
        return None
    try:
        r = subprocess.run([cli, "eval", path], capture_output=True, timeout=180)
        d = json.loads(r.stdout.decode("utf-8", "replace"))
        return _eval_from(d)
    except (subprocess.TimeoutExpired, ValueError, OSError, KeyError, TypeError):
        return None


def same(a: dict | None, b: dict | None) -> bool:
    if not a or not b or a.get("errors") or not a.get("area") or not b.get("area"):
        return False
    close = lambda x, y: abs(x - y) <= REL * max(abs(x), abs(y), 1.0)  # noqa: E731
    # A solid and an open shell cannot match. Two open shells can be compared
    # by area, bounds and the final position-sensitive face check.
    av, bv = a.get("volume"), b.get("volume")
    if bool(av) != bool(bv) or (av and not close(av, bv)):
        return False
    if not close(a["area"], b["area"]):
        return False
    if a.get("lo") and a.get("hi") and b.get("lo") and b.get("hi"):
        size = max(max(h - lo for lo, h in zip(b["lo"], b["hi"])), 1.0)
        if not all(abs(x - y) <= REL * size for x, y in zip(a["lo"] + a["hi"], b["lo"] + b["hi"])):
            return False
        ac, bc = a.get("com"), b.get("com")
        if bv and ac and bc and not all(abs(x - y) <= REL * size for x, y in zip(ac, bc)):
            return False
    return True


def same_volume(a: dict | None, b: dict | None) -> bool:
    """Compare volume independently of the coarser metric filter."""
    if a is None or b is None:
        return False
    av, bv = a.get("volume") or 0.0, b.get("volume") or 0.0
    return bool(av) == bool(bv) and abs(av - bv) <= SHAPE_REL * max(abs(bv), 1.0)


class _GeometryKey:
    """Search equivalence using the same bounds and centroid tolerance as Rust.

    `copies` for the ways to place copies: a small hole put elsewhere on a large part hardly
    moves the centre of mass, so there only what the kernel's rounding explains is the same."""
    def __init__(self, r, copies=False):
        self.volume = round(r.get("volume") or 0.0, 6)
        self.area = round(r.get("area") or 0.0, 6)
        self.bounds = tuple(round(x, 6) for x in (r.get("lo") or []) + (r.get("hi") or []))
        self.com = r.get("com")
        size = max((h - lo for lo, h in zip(r.get("lo") or [], r.get("hi") or [])), default=1.0)
        self.tol = (SAME if copies else REL) * max(size, 1.0)

    def same_but_mass(self, other):
        return (self.volume, self.area, self.bounds) == (other.volume, other.area, other.bounds)

    def __eq__(self, other):
        if not isinstance(other, _GeometryKey) or not self.same_but_mass(other):
            return False
        if self.com is None or other.com is None:
            return self.com is None and other.com is None
        return all(abs(a - b) <= max(self.tol, other.tol) for a, b in zip(self.com, other.com))


def geometry_key(r: dict, copies: bool = False) -> _GeometryKey:
    return _GeometryKey(r, copies)


def _raw_eval(cli: str, path: str, script: str | None = None) -> dict | None:
    args = [cli, "eval", script or path]
    if script:
        args += ["--in", path]
    try:
        result = subprocess.run(args, capture_output=True, timeout=180)
        # A failed kernel evaluation can still print a partial measurement. It
        # cannot establish a volume difference.
        if result.returncode != 0:
            return None
        return json.loads(result.stdout.decode("utf-8", "replace"))
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return None


def _difference_volume(cli: str, target_path: str, tool_path: str) -> float | None:
    """Volume of target minus tool through SolidCraft, or None if that difference cannot be checked."""
    volume = ((_difference(cli, target_path, tool_path) or {}).get("total") or {}).get("volume_mm3")
    return float(volume) if volume is not None else None


def _difference_pieces(cli: str, target_path: str, tool_path: str) -> list | None:
    """Each piece target minus tool leaves, by volume and box, or None when that can't be told."""
    evaluated = _difference(cli, target_path, tool_path)
    try:
        return None if evaluated is None else [(b["volume_mm3"] + 0.0, [*b["bbox"]["min"], *b["bbox"]["max"]]) for b in evaluated["bodies"]]
    except (KeyError, TypeError):
        return None


def _difference(cli: str, target_path: str, tool_path: str) -> dict | None:
    """Target minus tool, as SolidCraft measures it."""
    target = _raw_eval(cli, target_path)
    tool = _raw_eval(cli, tool_path)
    import math
    def valid(d):
        volume = (d or {}).get("total", {}).get("volume_mm3")
        return (isinstance(volume, (int, float)) and math.isfinite(volume) and volume > 0 and
                not any(s.get("error") for s in d.get("timeline", [])))
    if not valid(target) or not valid(tool):
        return None
    target_names = [b.get("name") for b in (target or {}).get("bodies", []) if b.get("name")]
    tool_names = [b.get("name") for b in (tool or {}).get("bodies", []) if b.get("name")]
    if len(target_names) != 1 or len(tool_names) != 1:
        return None
    tmp = tempfile.mkdtemp(prefix="sw2sc-shape-")
    try:
        insert = os.path.join(tmp, "insert.json")
        combined = os.path.join(tmp, "combined.solidcraft")
        reply = os.path.join(tmp, "insert-result.json")
        script = {"commands": [{"command": "component.insert_design", "params": {"path": tool_path, "name": "Reference"}}]}
        with open(insert, "w", encoding="utf-8") as fh:
            json.dump(script, fh)
        result = subprocess.run([cli, "run", insert, "--in", target_path, "--results", "--json-out", reply,
                                 "--save", combined], capture_output=True, timeout=180)
        if result.returncode:
            return None
        with open(reply, encoding="utf-8") as fh:
            inserted = json.load(fh)
        created = inserted[-1].get("created_bodies", []) if inserted else []
        if len(created) != 1:
            return None
        cut = os.path.join(tmp, "cut.json")
        script = {"commands": [{"command": "solid.combine", "params": {"target": target_names[0], "tools": created, "operation": "cut"}}]}
        with open(cut, "w", encoding="utf-8") as fh:
            json.dump(script, fh)
        evaluated = _raw_eval(cli, combined, cut)
        if not evaluated or any(s.get("error") for s in evaluated.get("timeline", [])):
            return None
        return evaluated
    except (OSError, ValueError, IndexError, subprocess.TimeoutExpired):
        return None
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def shape_differences_within(extra: float | None, missing: float | None, reference_volume: float) -> bool:
    """Both directions must be checked and within the same relative volume tolerance."""
    if extra is None or missing is None:
        return False
    return abs(extra) <= SHAPE_REL * max(abs(reference_volume), 1.0) and abs(missing) <= SHAPE_REL * max(abs(reference_volume), 1.0)


def _canonical_face(face: dict) -> dict | None:
    import copy
    if not isinstance(face, dict):
        return None
    out = copy.deepcopy(face)
    for key in ("name", "index", "point"):
        out.pop(key, None)

    cylinder = out.get("cylinder")
    if cylinder is not None:
        if not isinstance(cylinder, dict):
            return None
        axis = cylinder.get("axis")
        origin = cylinder.get("origin")
        if not isinstance(axis, list) or not isinstance(origin, list) or len(axis) != 3 or len(origin) != 3:
            return None
        import math
        if not all(isinstance(x, (int, float)) and not isinstance(x, bool) and math.isfinite(x) for x in axis + origin):
            return None
        norm2 = sum(a * a for a in axis)
        if not math.isfinite(norm2) or norm2 <= 1e-24:
            return None
        along = sum(a * p for a, p in zip(axis, origin)) / norm2
        cylinder["origin"] = [p - along * a for p, a in zip(origin, axis)]
    return out


def _geometry_close(a, b, key: str, scale: float) -> bool:
    if key in ("plane_normal", "direction", "undirected_direction"):
        if key == "plane_normal" and a is None and b is None:
            return True
        if (not isinstance(a, list) or not isinstance(b, list) or len(a) != 3 or len(b) != 3
                or not all(isinstance(v, (int, float)) and not isinstance(v, bool) for v in a + b)
                or any(not abs(sum(v * v for v in vec) - 1.) <= 1e-4 for vec in (a, b))):
            return False
        close = lambda sign: all(abs(x - sign * y) <= 1e-6 for x, y in zip(a, b))  # noqa: E731
        # Compare orientations directly so tiny components cannot choose the sign.
        return close(1) or (key != "direction" and close(-1))
    if isinstance(a, (int, float)) and not isinstance(a, bool) and isinstance(b, (int, float)) and not isinstance(b, bool):
        # Face inspection is approximate and cannot establish the Boolean volume bound.
        tolerance = REL * (max(abs(a), abs(b), 1.0) if key == "area" else scale)
        return abs(a - b) <= tolerance
    if type(a) is not type(b):
        return False
    if isinstance(a, list):
        return len(a) == len(b) and all(_geometry_close(x, y, key, scale) for x, y in zip(a, b))
    if isinstance(a, dict):
        def child(k):
            return ("undirected_direction" if key in ("cylinder", "torus") else "direction") if k == "axis" else k
        return a.keys() == b.keys() and all(_geometry_close(a[k], b[k], child(k), scale) for k in a)
    return a == b


def same_shape_by_faces(cli: str, reference_path: str, candidate_path: str) -> bool:
    """Position-sensitive face evidence when a boolean comparison is unavailable. This never
    overrides a measured difference beyond tolerance."""
    candidate = evaluate(cli, candidate_path)
    reference = evaluate(cli, reference_path)
    if not same(candidate, reference) or not same_volume(candidate, reference):
        return False
    scale = max(max(h - lo for lo, h in zip(reference["lo"], reference["hi"])), 1.0) if reference.get("lo") else 0.0
    if not scale:
        return False
    from . import fillets
    with open(reference_path, encoding="utf-8") as fh:
        reference_design = json.load(fh)
    with open(candidate_path, encoding="utf-8") as fh:
        candidate_design = json.load(fh)
    with tempfile.TemporaryDirectory(prefix="sw2sc-faces-") as tmp:
        wanted = fillets.body_faces(reference_design, cli, tmp)
        remaining = fillets.body_faces(candidate_design, cli, tmp)
    if not wanted or not remaining or len(wanted) != len(remaining) or any(not f.get("exact") for f in wanted + remaining):
        return False
    try:
        remaining = [_canonical_face(f) for f in remaining]
    except (AttributeError, TypeError):
        return False
    if any(f is None for f in remaining):
        return False
    for face in wanted:
        canonical = _canonical_face(face)
        if canonical is None:
            return False
        index = next((i for i, other in enumerate(remaining) if _geometry_close(canonical, other, "", scale)), None)
        if index is None:
            return False
        remaining.pop(index)
    return True


BOUNDARY_MM = 0.01   # how far apart two surfaces or edges of one solid may be told to lie


def faces_pair(reference: list, candidate: list, tol: float) -> bool:
    """Whether each face of one list is a different face of the other (`same_boundary`)."""
    plain = ("plane", "cylinder", "cone", "sphere", "torus")

    def listed(faces):
        out = []
        for face in faces:
            c = _canonical_face(face)
            area, at = (c or {}).get("area"), (c or {}).get("centroid")
            if not c or not isinstance(c.get("surface_type"), str) or not isinstance(area, (int, float)) \
                    or not math.isfinite(area) or area <= 0 or not isinstance(at, list) or len(at) != 3:
                return None
            # (the surface's own numbers: all but the area, the centre and how the face is named)
            surface = {k: v for k, v in c.items() if k not in ("area", "centroid", "exact")}
            out.append((surface, c["surface_type"] in plain, area, at))
        return out
    wanted, left = listed(reference), listed(candidate)
    if not wanted or not left or len(wanted) != len(left):
        return False
    for surface, flat, area, at in wanted:
        near = []
        for k, (other, also, size, centre) in enumerate(left):
            if abs(area - size) > 1e-4 * max(area, size) or math.dist(at, centre) > tol:
                continue
            if flat and also:
                fits = _geometry_close(surface, other, "", tol / REL)
            else:
                fits = not {surface["surface_type"], other["surface_type"]} & {"plane", "cylinder"}
            if fits:
                near.append((math.dist(at, centre), k))
        if not near:
            return False
        left.pop(min(near)[1])
    return True


def edges_pair(reference: list, candidate: list, tol: float) -> bool:
    """Whether the edges (start, end, mid, length) of the two lists are the same lines: each has
    its like in the other, and those left over are as long together. Left over may be what no shape
    shows: where a closed edge begins, a vertex more on an edge."""
    def listed(edges):
        out = []
        for start, end, mid, length in edges:
            if not isinstance(length, (int, float)) or not math.isfinite(length):
                return None
            if math.dist(start, end) < 1e-6:   # closed: it may start anywhere, its centre stays
                start = end = mid = [(a + b) / 2 for a, b in zip(start, mid)]
            out.append((start, end, mid, length))
        return out
    wanted, left = listed(reference), listed(candidate)
    if not wanted or not left:
        return False
    over = []
    for start, end, mid, length in wanted:
        like = next((k for k, (s, e, m, size) in enumerate(left)
                     if abs(length - size) <= 2 * tol and math.dist(mid, m) <= tol
                     and (max(math.dist(start, s), math.dist(end, e)) <= tol
                          or max(math.dist(start, e), math.dist(end, s)) <= tol)), None)
        if like is None:
            over.append(length)
        else:
            left.pop(like)
    n = max(len(over), len(left))
    return n * 2 <= len(wanted) and abs(sum(over) - sum(x[3] for x in left)) <= 2 * tol * (n + 1)


def same_boundary(cli: str, reference_path: str, candidate_path: str) -> bool:
    """Whether the two solids have the same boundary: every face of one is a face of the other, and
    so is every edge. Asks for no boolean: SolidCraft can take minutes to cut two solids from each
    other that lie within thousandths of a millimetre, as a round it computes and the one saved in
    the part do. False says nothing (the same surface may be split into other faces): the boolean
    decides then. A face that is free-form in either solid is told by its area and its centre."""
    candidate, reference = evaluate(cli, candidate_path), evaluate(cli, reference_path)
    if not same(candidate, reference) or not same_volume(candidate, reference) or not (reference.get("volume") or 0) > 0 \
            or not reference.get("lo"):
        return False
    tol = min(BOUNDARY_MM, 5e-4 * max(h - lo for lo, h in zip(reference["lo"], reference["hi"])))
    from . import fillets
    try:
        with open(reference_path, encoding="utf-8") as fh:
            theirs = json.load(fh)
        with open(candidate_path, encoding="utf-8") as fh:
            ours = json.load(fh)
        with tempfile.TemporaryDirectory(prefix="sw2sc-boundary-") as tmp:
            return faces_pair(fillets.body_faces(theirs, cli, tmp) or [], fillets.body_faces(ours, cli, tmp) or [], tol) \
                and edges_pair(_design_edges(cli, theirs, tmp, False), _design_edges(cli, ours, tmp, False), tol)
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return False


def shape_evidence(cli: str, reference_path: str, candidate_path: str) -> str:
    """Describe the evidence available for a shape comparison."""
    reference = _raw_eval(cli, reference_path)
    candidate = _raw_eval(cli, candidate_path)
    if reference is None or candidate is None:
        return "unverified"
    if not same_volume(_eval_from(candidate), _eval_from(reference)):
        return "mismatch"
    volume = (reference.get("total") or {}).get("volume_mm3")
    if not volume:
        return "face_match" if same_shape_by_faces(cli, reference_path, candidate_path) else "unverified"
    extra = _difference_volume(cli, candidate_path, reference_path)
    missing = _difference_volume(cli, reference_path, candidate_path)
    if any(v is not None and not math.isfinite(v) for v in (extra, missing)):
        return "unverified"
    tolerance = SHAPE_REL * max(abs(volume), 1.0)
    if extra is not None and abs(extra) > tolerance or missing is not None and abs(missing) > tolerance:
        return "mismatch"
    if extra is not None and missing is not None:
        return "boolean_match"
    return "face_match" if same_shape_by_faces(cli, reference_path, candidate_path) else "unverified"


def same_shape(cli: str, reference_path: str, candidate_path: str) -> bool:
    """The search's own check: the same faces and edges, or a boolean comparison, or, where that is
    unavailable, face evidence."""
    return same_boundary(cli, reference_path, candidate_path) \
        or shape_evidence(cli, reference_path, candidate_path) in ("boolean_match", "face_match")


LAST: dict = {}   # the closest rebuild attempt yet: its numbers, against the reference


def _gap(a: dict, b: dict) -> float:
    """How far apart two evaluations are, for keeping the closest attempt: volume first, then
    area, and a design that doesn't build counts as far."""
    va, vb = a.get("volume") or 0.0, b.get("volume") or 0.0
    aa, ab = a.get("area") or 0.0, b.get("area") or 0.0
    gap = abs(va - vb) / max(abs(vb), 1e-9) + abs(aa - ab) / max(abs(ab), 1e-9)
    return gap + (1.0 if a.get("errors") else 0.0)


def _judge(cli: str, path: str, ref: dict) -> bool:
    """Evaluate a candidate, remember how close it came (LAST), and say whether it matches."""
    r = evaluate(cli, path)
    if r:
        if not LAST.get("eval") or _gap(r, LAST["ref"]) < _gap(LAST["eval"], LAST["ref"]):
            LAST["eval"] = r
    return same(r, ref) and same_volume(r, ref)


def mismatch_signature(ours: dict | None, ref: dict | None) -> str:
    """Why a rebuild doesn't match, in the shape of a cause: which number is wrong and which way.
    The first thing to look at follows from it — an island or a cut that didn't take makes
    material, a missing feature takes it away, a missing fillet changes the area alone."""
    if not ours:
        return "no build to compare"
    if ours.get("errors"):
        msg = str(ours["errors"][0])
        msg = msg[len("not supported yet: "):] if msg.startswith("not supported yet: ") else msg
        return "does not build: " + msg.split(". ")[0]
    if not ours.get("volume") or not ref or not ref.get("volume"):
        return "no volume to compare"
    dv = (ours["volume"] - ref["volume"]) / abs(ref["volume"])
    da = (ours["area"] - ref["area"]) / abs(ref["area"]) if ref.get("area") else 0.0
    if abs(dv) <= REL and abs(da) > REL:
        return f"same volume, area {da:+.1%}: a fillet or chamfer is missing or wrong"
    if dv > REL:
        return f"too much material ({dv:+.1%}): a loop is an island, or a cut didn't take"
    if dv < -REL:
        return f"too little material ({dv:+.1%}): a feature is missing, or its direction is wrong"
    if ours.get("lo") and ref.get("lo"):
        d = [o - r for o, r in zip(ours["lo"] + ours["hi"], ref["lo"] + ref["hi"])]
        if any(abs(x) > 0.1 for x in d):
            return ("volume and area agree, the box doesn't: " +
                    ", ".join(f"{x:+.2f}" for x in d) + " mm (lo, hi)")
    if ours.get("lo") and ref.get("lo") and ours.get("com") and ref.get("com"):
        size = max(max(h - lo for lo, h in zip(ref["lo"], ref["hi"])), 1.0)
        if any(abs(a - b) > REL * size for a, b in zip(ours["com"], ref["com"])):
            d = ", ".join(f"{a - b:+.2f}" for a, b in zip(ours["com"], ref["com"]))
            return f"volume, area and box agree, the centre of mass doesn't: {d} mm (a feature at the other end)"
    return ("totals, box and centre of mass agree, the shape doesn't "
            f"(it must match within 1e-5 of the volume): volume {dv:+.4%}, area {da:+.4%}")


def fully_decoded(feats: list | None) -> bool:
    if not feats:
        return False
    # Unknown features and unresolved geometry must remain visible to the rebuild gate.
    # Reference features explicitly classified as absorbed have no independent solid.
    if any(f.kind == "tbd" or (getattr(f, "reason", "") and f.kind != "absorbed") for f in feats):
        return False
    for f in feats:
        if f.kind == "sketch" and (not f.sketch or not f.sketch.planes or f.sketch.problems):
            return False
    kinds = {f.kind for f in feats}
    # an import is a solid to build on when its body as imported is in the file
    if any(f.kind == "import" and not f.import_body for f in feats):
        return False
    # a part whose whole solid is imported bodies has nothing left to decode: its tree
    # rebuilds from the imports alone (verified: 2x5 header, M3 Square Nut match exactly)
    if not (kinds & {"boss", "cut", "revolve", "revcut", "sweep", "loft", "sheetbase"}) and \
            any(f.kind == "import" and f.import_body for f in feats):
        return True
    return bool(kinds & {"boss", "cut", "revolve", "revcut", "sweep", "loft", "sheetbase"})  # fillets need a solid first


def dimension_is_linked(name: str, params: dict, linked: set) -> bool:
    """Include a radius constraint driven by a diameter parameter."""
    return name in params and (name in linked or any(
        key in linked and p.get("expr") == f"{name} / 2" for key, p in params.items()))


def sketch_dimension_coverage(feats: list, design: dict) -> dict:
    """Count decoded dimensions linked to model parameters in the delivered sketches."""
    from .design import param_name
    params = {p.get("name"): p for p in design.get("params", []) if p.get("model")}
    expected, retained = set(), set()
    for f in feats:
        if f.kind != "sketch" or not f.sketch:
            continue
        linked = {c.get("param") for g in design.get("features", [])
                  if g.get("type") == "sketch" and g.get("name") == f.name and not g.get("suppressed")
                  for c in g.get("sketch", {}).get("constraints", [])}
        for dim in f.sketch.dims:
            if not dim[0]:
                continue
            name = param_name(f.name, dim[0])
            expected.add(name)
            if dimension_is_linked(name, params, linked):
                retained.add(name)
    return {"decoded": len(expected), "retained": len(retained), "missing": sorted(expected - retained)}


def _reference_has_no_volume(feats: list, reference: dict, ref: dict) -> str | None:
    """Why no rebuild can match a reference that opens without a volume: the tree makes a solid,
    and a solid never matches loose surfaces. Where the part's own geometry is written as a closed
    solid, that it opens as surfaces is a fault of its own. A surface part whose tree deletes
    bodies can still end as surfaces."""
    kinds = {f.kind for f in feats}
    if ref["volume"] or not kinds & {"boss", "revolve", "sweep", "loft", "rib", "sheetbase"}:
        return None
    steps = [f["step"] for f in reference.get("features", []) if isinstance(f.get("step"), str)]
    if any("MANIFOLD_SOLID_BREP" in s or "BREP_WITH_VOIDS" in s for s in steps):
        return ("the part's own solid: SolidCraft opens it as surfaces, without a volume, though the file holds a "
                "closed solid (a fault in the geometry as written, not in the feature tree)")
    if kinds & {"deletebody", "split", "surfcut"}:
        return None
    return "the part's own geometry: it is surfaces without a volume, which a tree that makes a solid can't match"


# how a design is delivered (a function of it), and the text of the one that passed the whole check
_PLACED: dict = {}


def checked(design: dict) -> bool:
    """Whether the last `rebuild` compared this very design with the part's own solid."""
    return _PLACED.get("checked") == json.dumps(design)


def _whole_match(cli: str, d: dict, path: str, ref: dict, ref_path: str) -> bool:
    """Whether the design `d`, written to `path`, matches the part's own solid: compared as it is
    delivered, so that the same check isn't made again for that very design."""
    placing = _PLACED.get("placing")
    if _REFUSED["left"]:
        other = _only_rounds_differ(cli, d, placing(d) if placing else d, os.path.dirname(path), ref, ref_path)
        if other is None:
            return False
        d["features"] = other["features"]
        _PLACED["checked"] = json.dumps(placing(d) if placing else d)
        _PLACED["left_out"] = list(_REFUSED["left"])
        return True
    if not placing:
        return _judge(cli, path, ref) and (
            same_shape(cli, ref_path, path) or _only_rounds_differ(cli, d, d, os.path.dirname(path), ref, ref_path) is not None)
    text = json.dumps(placing(d))
    placed = os.path.join(os.path.dirname(path), "placed.solidcraft")
    with open(placed, "w", encoding="utf-8") as fh:
        fh.write(text)
    if not _judge(cli, placed, ref) or not same_shape(cli, ref_path, placed) \
            and _only_rounds_differ(cli, d, json.loads(text), os.path.dirname(path), ref, ref_path) is None:
        return False
    _PLACED["checked"] = text
    return True


def _only_rounds_differ(cli, d, placed, tmp, ref, ref_path):
    """The design `d` (`placed` as it is delivered) where it is the part's own solid but for the
    rounds it leaves out (`left_out.explains`), or None. A round made a hair smaller is made smaller
    still for that, as SolidCraft can't cut solids from each other that lie so close. Where one of
    the other edge sets a round left out may be on fits instead, the design with it is given."""
    from . import fillets
    hair = " - " + _left_out.EASE_MM
    gone = {n for n, _why in _REFUSED["left"]}
    if not gone and not any(str(g.get("radius", "")).endswith(hair) for g in d.get("features", [])):
        return None

    def write(name, design):
        path = os.path.join(tmp, name)
        with open(path, "w", encoding="utf-8") as fh:
            json.dump(design, fh)
        return path
    r = evaluate(cli, write("rounds.solidcraft", placed))
    if not r or r["errors"] or not r["volume"] or not ref.get("volume"):
        return None
    probe = json.loads(json.dumps(placed))
    fixed, choices = [], []   # (of one left out: where it is, and each edge set it may be on)
    for at, g in enumerate(d["features"]):
        eased = not g.get("suppressed") and str(g.get("radius", "")).endswith(hair)
        if not eased and not (g.get("suppressed") and g["name"] in gone):
            continue
        size = next((_round_size(f) for f in _REFUSED["feats"] if f.name == g["name"]), None)
        records: list = []
        fillets.body_edges(dict(d, features=d["features"][:at]), cli, tmp, records=records)

        def picked(names):
            found = [e for e in records if e.get("name") in names]
            return found if found and len(found) >= len(names) else None
        if size is None:
            return None
        if eased:
            same_one = next((p for p in probe["features"] if p["name"] == g["name"] and p.get("radius") == g["radius"]), None)
            edges = picked(g["edge_names"])
            if same_one is None or edges is None:
                return None
            less = _left_out.compare_less(size)
            same_one["radius"] = g["radius"][:-len(hair)] + f" - {less!r}"
            fixed.append(_left_out.smaller(edges, size, less))
        else:
            sets = [(g["edges"], g["edge_names"])] + [s for s in _REFUSED["sets"].get(g["name"], []) if s[1] != g["edge_names"]]
            choices.append([(at, s, _left_out.whole(e, size)) for s in sets for e in [picked(s[1])] if e])
    if len(choices) != len(gone):
        return None
    # volumes further apart than any such round makes: not worth cutting the solids from each other,
    # which can take SolidCraft minutes
    allowed = _left_out.most(fixed) + sum(max((_left_out.most([w]) for _at, _s, w in c), default=0.0) for c in choices)
    if abs(r["volume"] - ref["volume"]) > allowed + _left_out.SHAPE_REL * max(ref["volume"], 1.0):
        return None
    path = write("rounds.solidcraft", probe)
    extra = _difference_pieces(cli, path, ref_path)
    lacking = None if extra is None else _difference_pieces(cli, ref_path, path)
    if lacking is None:
        return None
    for way in itertools.islice(itertools.product(*choices), 64):
        if _left_out.explains(extra + lacking, fixed + [w for _at, _s, w in way], ref["volume"]):
            out = dict(d, features=list(d["features"]))
            for at, (edges, names), _w in way:
                out["features"][at] = dict(out["features"][at], edges=edges, edge_names=names)
            return out
    return None


def rebuild(feats: list, reference: dict, name: str, cli: str | None = None, placing=None,
            saved_vertices=None) -> dict | None:
    """The feature tree as a SolidCraft design whose rebuild matches `reference` (a design with
    the part's own solid), or None. `placing` turns a design into the one that is delivered: that
    one is compared (`checked`)."""
    _PLACED.clear()
    _PLACED["placing"] = placing
    cli = cli or find_cli()
    if not cli or not fully_decoded(feats):
        return None
    tmp = tempfile.mkdtemp(prefix="sw2sc-verify-")
    LAST.clear()
    _EVALS.clear()
    _FACES.clear()
    _DEAD_ENDS.clear()
    import time
    KEEP.update(at=-1, best=None, partial=None, not_compared=None)
    budget = TIME_BUDGET * (PARTIAL_SEARCH_SHARE if KEEP["on"] else 1.0)
    partial_until = time.time() + TIME_BUDGET
    _deadline[0] = time.time() + budget
    _REFUSED.update(fails={}, deepest=-1, deep_at=time.time(), until=time.time() + 0.5 * budget, patience=0.1 * budget,
                    left=[], sets={}, feats=feats)
    # LOOP PREVENTION: cap the number of _search attempts to prevent infinite loops on
    # pathological feature trees
    _max_rebuild_iterations = 500
    _rebuild_iteration = 0
    try:
        ref_path = os.path.join(tmp, "ref.solidcraft")
        with open(ref_path, "w", encoding="utf-8") as fh:
            json.dump(reference, fh)
        ref = evaluate(cli, ref_path)
        if not ref or not (ref["volume"] or ref["area"]):
            return None
        LAST["ref"] = ref
        if ref.get("lo") and ref.get("hi"):
            _prefer_kept_planes(feats, ref["lo"], ref["hi"])
        why = _reference_has_no_volume(feats, reference, ref)
        if why:
            stop(name, why)
            if KEEP["on"]:
                _deadline[0] = partial_until
                KEEP["not_compared"] = why
                KEEP["partial"] = _partial_tree(name, feats, cli, tmp, ref_path, saved_vertices)
            return None
        # A coil is a solid. An open reference cannot pass the solid/volume gate.
        sketches = {f.name: f.sketch for f in feats if f.kind == "sketch" and f.sketch}
        if not ref["volume"] and any(
                f.kind in ("sweep", "sweepcut") and getattr(f, "helix", None)
                and f.path in sketches and sketches[f.path].circles
                and f.profile in sketches and features.profile_loops(sketches[f.profile]) for f in feats):
            if KEEP["on"]:
                _deadline[0] = partial_until
                KEEP["not_compared"] = "helical sweep: verification requires a closed reference solid"
                KEEP["partial"] = _partial_tree(name, feats, cli, tmp, ref_path, saved_vertices)
            return None
        extr = [f for f in feats if f.kind in ("boss", "cut")]
        revs = [f for f in feats if f.kind in ("revolve", "revcut")]
        sks = {f.name: f for f in feats if f.kind == "sketch"}
        sk_list = list(sks.values())
        options = ["positive", "negative", "symmetric"]
        rev_opts = [[(a, s) for a in range(min(8, len(features.revolve_axis_options(sks[f.profile].sketch)))) for s in (1, -1)]
                    for f in revs]
        path = os.path.join(tmp, "feat.solidcraft")
        _box.update(relax=False, blocked=False)
        # a part with a surface cut or a body delete discards pieces the box check can't
        # foresee: the relaxed pass (which admits them) goes first, with the full budget
        relax_first = any(f.kind in ("surfcut", "deletebody") for f in feats)
        # A conflicting extrude can justify trying alternative sketch frames.
        conflicting_extrude = any(getattr(f, "alt_kind", None) for f in extr)
        for constraints in (True, "dimensions", False):  # preserve dimensions if relations prevent a match
            _shut.update(unclosed=set(), by_curves=set(), closed=set(), hopeless=None)
            if relax_first:
                _box["relax"] = True
                found = _search(name, feats, extr, revs, sk_list, options, rev_opts, path, cli, ref, constraints, ref_path)
                _box.update(relax=False, blocked=False)
                if found:
                    return found
            found = _search(name, feats, extr, revs, sk_list, options, rev_opts, path, cli, ref, constraints, ref_path,
                            guided=conflicting_extrude and not relax_first)
            if found:
                return found
            _rebuild_iteration += 1
            if _rebuild_iteration > _max_rebuild_iterations:
                import sys
                sys.stderr.write(f"{name}: rebuild() stopped after {len(feats)} features (max {_max_rebuild_iterations} searches) to prevent infinite loop\n")
                return None
            if _box["blocked"] and not relax_first and not _shut["hopeless"]:
                _box["relax"] = True
                found = _search(name, feats, extr, revs, sk_list, options, rev_opts, path, cli, ref, constraints, ref_path)
                _box.update(relax=False, blocked=False)
                if found:
                    return found
        # a round SolidCraft can't build stopped it: the rest of the tree without that round, where
        # nothing else tells it from the part
        while len(_REFUSED["left"]) < _left_out.MAX_LEFT_OUT and not past_deadline():
            refused = _refused_round()
            if refused is None:
                break
            _REFUSED["left"].append(refused)
            _REFUSED.update(deepest=-1, deep_at=time.time())
            _DEAD_ENDS.clear()
            for constraints in (True, "dimensions", False):
                _shut.update(unclosed=set(), closed=set(), hopeless=None)
                # (with the box check first, then without it where that check stopped something, as above)
                _box["blocked"] = False
                for relaxed in ((True,) if relax_first else (False, True)):
                    if relaxed and not relax_first and (not _box["blocked"] or _shut["hopeless"]):
                        break
                    _box["relax"] = relaxed
                    found = _search(name, feats, extr, revs, sk_list, options, rev_opts, path, cli, ref, constraints, ref_path)
                    _box["relax"] = False
                    if found:
                        return found
        if KEEP["on"]:
            _deadline[0] = partial_until
            KEEP["partial"] = _partial_tree(name, feats, cli, tmp, ref_path, saved_vertices)
        return None
    finally:
        _REFUSED.update(fails={}, left=[], feats=[], until=float("inf"))
        shutil.rmtree(tmp, ignore_errors=True)
        _deadline[0] = float("inf")


def readable(feats: list) -> tuple[list, list]:
    """The features that can be written into a tree at all (those read, and whose sketches are),
    and the others as (name, why)."""
    out, missing, gone = [], [], set()
    for f in feats:
        why = None
        if f.kind == "tbd" or (getattr(f, "reason", "") and f.kind != "absorbed"):
            why = getattr(f, "reason", "") or "not converted yet"
        elif f.kind == "sketch" and (not f.sketch or not f.sketch.planes or f.sketch.problems):
            why = "its sketch isn't read whole"
        elif f.kind == "import" and not f.import_body:
            why = "its imported body isn't in the file"
        else:
            need = next((p for p in (f.profile, getattr(f, "path", None)) if p and p in gone), None)
            if need:
                why = f"it needs {need}, which isn't in the tree"
        if why:
            gone.add(f.name)
            missing.append((f.name, why))
        else:
            out.append(f)
    return out, missing


def _suppress(d: dict, names: list) -> None:
    off = {n for n, _why in names}
    for g in d["features"]:
        if g["name"] in off:
            g["suppressed"] = True


def _partial_tree(name: str, feats: list, cli: str, tmp: str, ref_path: str, saved_vertices=None) -> dict | None:
    """The tree built a feature at a time, each feature that doesn't build left suppressed, from
    the choices the search got furthest with. It is not the part's shape."""
    from . import fillets
    choices, picked, planes, constraints = KEEP["best"] or ({}, {}, {}, True)
    picked = dict(picked)
    # a round the search had left out is tried again here, on each of its edge sets, so that it
    # is named with its reason if it stays suppressed
    for key in [k for k in picked if k.startswith("leave:")]:
        picked.pop(key)
        picked.pop(key[len("leave:"):], None)
    # (the search's record of which face is which belongs to the last round it made: taken for an
    # earlier round it can leave that one with no edges)
    picked.pop("", None)
    feats = list(feats)
    path = os.path.join(tmp, "partial.solidcraft")
    suppressed, missing = [], []
    solid = late = False

    def write(upto=None):
        d = features.design(name, feats, choices, planes, constraints, picked, upto, saved_vertices)
        return d, d.pop("pending", None)

    def measure(d):
        _suppress(d, suppressed)
        with open(path, "w", encoding="utf-8") as fh:
            json.dump(d, fh)
        return evaluate(cli, path)

    for feature in [f.name for f in feats if f.kind not in ("sketch", "absorbed")]:
        f = next((g for g in feats if g.name == feature), None)
        if f is None:
            continue
        if late:
            suppressed.append((feature, "not tried: the time ran out"))
            continue
        d, pending = write(feature)
        if pending:
            if pending != feature or f.kind not in ("fillet", "chamfer"):
                missing.append((feature, "no way to make it was found"))
                feats.remove(f)
                continue
            # its edges: the first set that builds, else it stays suppressed on the first set
            # (found on the body as built so far, without what already failed)
            _suppress(d, suppressed)
            found = fillets.candidates(d, f, feats, cli, tmp, picked.get(""), _reference_edges(cli, ref_path))
            why = "not tried: the time ran out" if past_deadline() else "its edges weren't found"
            for edges, amaps in found[:fillets.choice_limit(f)]:
                trial = dict(picked, **{feature: edges, "": amaps})
                d = features.design(name, feats, choices, planes, constraints, trial, feature, saved_vertices)
                d.pop("pending", None)
                r = measure(d)
                if r is None:
                    why, late = "not tried: the time ran out", True
                    break
                if not r["errors"]:
                    picked = trial
                    break
                why = f"SolidCraft can't build it: {r['errors'][0]}"
            else:
                pass
            if feature not in picked:
                picked[feature] = found[0][0] if found else []
                suppressed.append((feature, why))
            continue
        r = measure(d)
        if r is None:
            suppressed.append((feature, "not tried: the time ran out"))
            late = True
        elif r["errors"]:
            suppressed.append((feature, f"SolidCraft can't build it: {r['errors'][0]}"))
        else:
            solid = solid or bool(r["volume"])
    while True:
        d, pending = write()
        if not pending:
            break
        at = next((g for g in feats if g.name == pending), None)
        if at is None:
            return None
        missing.append((pending, "no way to make it was found"))
        feats.remove(at)
    _suppress(d, suppressed)
    written = {g["name"] for g in d["features"]}
    suppressed = [x for x in suppressed if x[0] in written]
    return {"design": d, "suppressed": suppressed, "missing": missing} if solid else None


class _Product:
    """itertools.product of `options`, able to go on past every combination that starts as the
    last one did."""
    def __init__(self, options):
        self.options = [list(o) for o in options]
        self.next = [0] * len(self.options) if all(self.options) else None
        self.last = None

    def __iter__(self):
        return self

    def __next__(self):
        if self.next is None:
            raise StopIteration
        self.last = self.next
        self.skip_past(len(self.last) - 1)
        return tuple(o[k] for o, k in zip(self.options, self.last))

    def skip_past(self, k):
        """Past all that start as the last one did, up to index `k` (-1: past all of them)."""
        n = self.last[:k + 1] + [0] * (len(self.last) - k - 1)
        while k >= 0:
            n[k] += 1
            if n[k] < len(self.options[k]):
                self.next = n
                return
            n[k] = 0
            k -= 1
        self.next = None


class _PlaneChoices:
    """A frame for each sketch, one set at a time: the full product of their orders, with nearby
    alternatives of the best set before it where `guided`."""
    def __init__(self, orders, guided):
        self.product = _Product(orders)
        self.sets = _plane_sets(orders, self.product) if guided else self.product

    def __iter__(self):
        return self

    def __next__(self):
        return next(self.sets)

    def skip_past(self, k):
        """Go on past every set with the last one's frames for the sketches up to `k` (-1: past
        all). With many sketches after them those are billions of sets, which skipped one by one
        used up the whole time."""
        if k < 0:
            self.sets = iter(())
        elif self.product.last is not None:
            self.product.skip_past(k)


def _plane_sets(orders, product=None):
    """Try the best complete assignment, then nearby alternatives and the full product."""
    if any(not order for order in orders):
        return
    base = tuple(order[0] for order in orders)
    seen = {base}
    yield base
    changes = list(itertools.islice(((i, k) for i, order in reversed(list(enumerate(orders)))
                                    for k in order[1:]), 64))
    for i, k in changes:
        candidate = base[:i] + (k,) + base[i + 1:]
        if candidate not in seen:
            seen.add(candidate)
            yield candidate
    pairs = ((a, b) for a, b in itertools.combinations(changes, 2) if a[0] != b[0])
    for (i, k), (j, v) in itertools.islice(pairs, 32):
        candidate = list(base)
        candidate[i], candidate[j] = k, v
        candidate = tuple(candidate)
        if candidate not in seen:
            seen.add(candidate)
            yield candidate
    for candidate in itertools.product(*orders) if product is None else product:
        if candidate not in seen:
            yield candidate


def _along_edges(sk, plane, edges):
    """Length of non-construction sketch lines lying on straight reference edges, in mm."""
    import math
    (x, y, _normal), t, _source = plane
    def at(p):
        return [(t[i] + p[0] * x[i] + p[1] * y[i]) * 1000.0 for i in range(3)]
    total = 0.0
    for index, (p, q) in enumerate(sk.lines):
        if index in sk.construction or p not in sk.points or q not in sk.points:
            continue
        a, b = at(sk.points[p]), at(sk.points[q])
        length = math.dist(a, b)
        if length < 1.0:
            continue
        direction = [(b[i] - a[i]) / length for i in range(3)]
        def on(point):
            s = sum((point[i] - a[i]) * direction[i] for i in range(3))
            return s if math.dist(point, [a[i] + s * direction[i] for i in range(3)]) < 0.05 else None
        most = 0.0
        for edge in edges:
            start, end, mid = edge[:3]
            if math.dist(mid, [(start[i] + end[i]) / 2 for i in range(3)]) > 0.05:
                continue
            u, v = on(start), on(end)
            if u is not None and v is not None:
                most = max(most, min(max(u, v), length) - max(min(u, v), 0.0))
        total += most
    return total


def _line_length(sk):
    """How long a sketch's lines are in all (mm), construction lines left out."""
    return sum(math.dist(sk.points[p], sk.points[q]) * 1000 for n, (p, q) in enumerate(sk.lines)
               if n not in sk.construction and p in sk.points and q in sk.points)


def _near_edge(face, ends, reach):
    """How far the furthest corner of a face is from the line of a straight edge, where the edge
    runs along the face's plane, just off it, with all the face's corners within `reach` of it and
    some of the face beside it; None elsewhere."""
    tol = 0.01
    p, n, corners = face
    a, b = ends
    along = [b[i] - a[i] for i in range(3)]
    length = math.sqrt(sum(x * x for x in along))
    if length < 1e-6 or not corners:
        return None
    u = [x / length for x in along]
    off = abs(sum((a[i] - p[i]) * n[i] for i in range(3)))
    if abs(sum(u[i] * n[i] for i in range(3))) > 1e-5 or off < tol or off > reach - tol:
        return None
    far, ts = 0.0, []
    for c in corners:
        r = [c[i] - a[i] for i in range(3)]
        t = sum(r[i] * u[i] for i in range(3))
        far = max(far, math.sqrt(max(sum(x * x for x in r) - t * t, 0.0)))
        ts.append(t)
    return far if far < reach + tol and max(ts) > tol and min(ts) < length - tol else None


def _made_by(face, ends, back):
    """Whether chamfering the straight edge between `ends`, set back by `back`, could have left
    this flat face: near it, with a corner one setback from it and none further."""
    far = _near_edge(face, ends, max(back))
    return far is not None and any(abs(far - d) < 0.01 for d in back)


def _cone_made_by(cone, on, back):
    """Whether chamfering the round edge through `on` (its start, middle and end), set back by
    `back`, could have left this cone: the edge goes round the cone's axis, just off the cone, one
    setback from the circle the cone is given at, which is where the chamfer ends on one of its two
    faces."""
    tol = 0.01
    p, axis, radius, sine = cone

    def place(q):   # (distance from the axis, distance along it)
        w = [q[i] - p[i] for i in range(3)]
        t = sum(w[i] * axis[i] for i in range(3))
        return math.sqrt(max(sum(x * x for x in w) - t * t, 0.0)), t
    r, t = place(on[1])
    if r < tol or any(abs(x - y) > 1e-3 for q in (on[0], on[2]) for x, y in zip(place(q), (r, t))):
        return False
    off = abs((r - radius) * math.sqrt(max(1 - sine * sine, 0.0)) - t * sine)
    far = math.hypot(r - radius, t)
    return tol < off < max(back) - tol and any(abs(far - d) < tol for d in back)


def _on_plane(built, face):
    """Whether a built face lies in the plane of one of the part's faces."""
    p, n, _corners = face
    m, q = built.get("plane_normal"), built.get("point")
    return (bool(m) and bool(q) and abs(sum(m[i] * n[i] for i in range(3))) > 1 - 1e-6
            and abs(sum((q[i] - p[i]) * n[i] for i in range(3))) < 1e-2)


def _ways_on_own_faces(cli, tmp, f, flips, build):
    """Only the ways that leave the most of a chamfer's own faces where the part has them: two ways
    can share their volume and area (a corner's two setbacks swapped)."""
    from . import fillets
    missed = []
    for flip in flips:
        d, r = build(flip)
        if not r or r["errors"]:
            missed.append(None)   # (it may still build without the tangent chain)
            continue
        built = fillets.body_faces(d, cli, tmp) or []
        missed.append(sum(not any(_on_plane(b, face) for b in built) for face in f.own_faces))
    least = min((m for m in missed if m is not None), default=None)
    return [w for w, m in zip(flips, missed) if m is None or m == least]


def _by_own_faces(cli, design, tmp, f, feats, found):
    """A chamfer's edge sets, checked against the chamfers' own faces in the part's solid. Edges
    that fit this chamfer's faces are added to each set that has room, and an edge that fits a later
    chamfer's faces (and none of this one's) may be taken out: SolidWorks can keep naming an edge
    that was since given to another chamfer. Those that could have made more of this one's faces go
    first, then those with fewer of a later one's edges, then those with more edges, then those with
    fewer edges that made no face (a face may be gone since). The faces are flat ones on straight
    edges and cones on round ones."""
    from . import fillets
    at = next((i for i, g in enumerate(feats) if g.name == f.name), 0)
    later = [g for g in feats[at + 1:] if g.kind == "chamfer" and (g.own_faces or g.own_cones)]
    if not f.own_faces and not f.own_cones and not later:
        return found

    def backs(g):
        first = g.radius_mm or 0.0
        second = g.chamfer_mm2
        if second is None:
            second = first if g.chamfer_deg is None else first * math.tan(math.radians(g.chamfer_deg))
        return first, second
    records = []
    fillets.body_edges(design, cli, tmp, records=records)
    edges = {r["name"]: (r["mid"], r["start"], r["end"]) for r in records
             if r.get("name") and r.get("mid") and r.get("start") and r.get("end")}

    def fits(g, name):
        e = edges.get(name)
        return e is not None and (any(_made_by(face, e[1:], backs(g)) for face in g.own_faces)
                                  or any(_cone_made_by(c, (e[1], e[0], e[2]), backs(g)) for c in g.own_cones))
    own = [n for n in edges if fits(f, n)]
    # a chamfer with faces of its own that no edge here could have made: an earlier step left its
    # edges gone
    # (a face a later step trimmed may reach no setback from its edge: looked for loosely here)
    reach = 3 * max(backs(f))
    if f.own_faces and not any(_near_edge(face, e[1:], reach) is not None for face in f.own_faces for e in edges.values()):
        return []
    claimed = {n for n in edges if n not in own and any(fits(g, n) for g in later)}
    # (cones that fit no edge here, cut back since or on a slanted corner, say nothing of the sets)
    if not f.own_faces and not own and not claimed:
        return found

    def names(s):
        return frozenset(n for _mid, n in s[0])
    count = len(f.edges)
    more = []
    for chosen, amaps in list(found) + [([], [])]:
        kept = [(m, n) for m, n in chosen if n not in claimed]
        kept += [(edges[n][0], n) for n in own if all(n != k for _m, k in kept)]
        s = (kept, amaps)
        if 0 < len(names(s)) <= count and all(names(o) != names(s) for o in list(found) + more):
            more.append(s)

    def key(solution):
        chosen = names(solution)
        lines = [edges[n][1:] for n in chosen if n in edges]
        lost = sum(not any(_made_by(face, e, backs(f)) for e in lines) for face in f.own_faces)
        rings = [(edges[n][1], edges[n][0], edges[n][2]) for n in chosen if n in edges]
        lost += sum(not any(_cone_made_by(c, e, backs(f)) for e in rings) for c in f.own_cones)
        return lost, len(chosen & claimed), -min(len(chosen), count), len(chosen - set(own))
    return sorted(list(found) + more, key=key)


def _design_edges(cli, design, tmp, seams=True):
    """Every edge of the design's bodies as (start, end, mid, length), mm. Without `seams`, not
    those one face alone has: a round face is slit there, a place no shape shows."""
    from . import fillets
    records = []
    fillets.body_edges(design, cli, tmp, records=records)
    return [(r["start"], r["end"], r["mid"], r.get("length")) for r in records
            if all(isinstance(r.get(k), list) and len(r[k]) == 3 for k in ("start", "end", "mid"))
            and (seams or not r.get("name") or _between_faces(r["name"]))]


def _between_faces(name):
    """Whether an edge's name joins two faces. A blend's own name, `blend(a|b)`, is of one face."""
    depth = 0
    for c in name:
        depth += (c == "(") - (c == ")")
        if c == "|" and depth == 0:
            return True
    return False


def _reference_edges(cli, ref_path):
    """Read reference edge positions and lengths once for ranking alternatives."""
    try:
        with open(ref_path, encoding="utf-8") as fh:
            reference = json.load(fh)
        with tempfile.TemporaryDirectory(prefix="sw2sc-edges-") as tmp:
            return _design_edges(cli, reference, tmp)
    except (OSError, ValueError, KeyError, TypeError):
        return []


def _edge_places(edges):
    """Where each edge (start, end, mid, length) lies, however its curve was split: a closed one
    by its centre (it may start anywhere on the curve), another by its middle; with its length."""
    out = []
    for start, end, mid, length in edges:
        closed = math.dist(start, end) < 1e-6
        at = [(a + b) / 2 for a, b in zip(start, mid)] if closed else mid
        out.append((closed, at, length or 0.0))
    return out


def edges_in_common(edges, ref_edges, tol=0.01):
    """How many of the edges are edges of the reference too (`tol` in mm)."""
    known = {}
    for closed, at, length in _edge_places(ref_edges):
        known.setdefault((closed, *(math.floor(c / tol) for c in at)), []).append((at, length))
    n = 0
    for closed, at, length in _edge_places(edges):
        cell = [math.floor(c / tol) for c in at]
        near = (q for d in itertools.product((-1, 0, 1), repeat=3)
                for q in known.get((closed, *(c + e for c, e in zip(cell, d))), ()))
        n += any(math.dist(at, p) <= tol and abs(length - size) <= tol for p, size in near)
    return n


def _reference_planes(cli, ref_path):
    """Read the reference's planar faces as unit normals and offsets in mm."""
    from . import fillets
    try:
        with open(ref_path, encoding='utf-8') as fh:
            reference = json.load(fh)
        with tempfile.TemporaryDirectory(prefix='sw2sc-planes-') as tmp:
            faces = fillets.body_faces(reference, cli, tmp) or []
        out = []
        for face in faces:
            n, p = face.get('plane_normal'), face.get('point')
            if not n or not p or len(n) != 3 or len(p) != 3 or not all(math.isfinite(v) for v in (*n, *p)):
                continue
            length = math.sqrt(sum(v*v for v in n))
            if length > 1e-12:
                n = tuple(v / length for v in n)
                out.append((n, sum(a*b for a, b in zip(n, p))))
        return out
    except (OSError, ValueError, KeyError, TypeError):
        return []


def _kept_plane_worth_trying(sk, lo, hi):
    """Whether the stored transform fits the box when most points of each other frame miss."""
    if not sk.kept_plane or not sk.planes:
        return False
    pts = _drawn_points(sk)
    if not pts:
        return False
    tol = REL * max(1.0, *(b - a for a, b in zip(lo, hi))) + 1e-6

    def outside(frame, origin):
        x, y, _ = frame
        return sum(any(not math.isfinite(w := (origin[i] + u*x[i] + v*y[i])*1000)
                       or w < lo[i] - tol or w > hi[i] + tol for i in range(3))
                   for u, v in pts)

    return outside(*sk.kept_plane) == 0 and all(2*outside(r, o) > len(pts) for r, o, _ in sk.planes)


def _prefer_kept_planes(feats, lo, hi):
    for f in feats:
        sk = f.sketch
        if sk and _kept_plane_worth_trying(sk, lo, hi):
            sk.add_plane(sk.kept_plane, "the sketch's transform")


def _drawn_points(sk):
    """Where a sketch's drawn curves run through: the ends of its lines and arcs, its splines'
    points, the centres of its circles and ellipses. An arc's own centre and the points kept for
    relations can lie far off the part on the right plane. A sketch without such curves (a
    hole's) gives all its points."""
    ids = {p for n, line in enumerate(sk.lines) if n not in sk.construction for p in line}
    ids |= {p for n, arc in enumerate(sk.arcs) if n not in sk.construction_arcs and n not in sk.arc_construction for p in arc[:2]}
    ids |= {c for n, (c, _r) in enumerate(sk.circles) if n not in sk.construction_circles}
    ids |= {p for spline in sk.splines for p in spline}
    ids |= {e[0] for e in sk.ellipses} | {p for c in sk.conics for p in c[:2]}
    return [at for p, at in sk.points.items() if p in ids] or list(sk.points.values())


def _plane_has_reference_support(frame, planes):
    """Whether a candidate sketch plane coincides with a reference face plane."""
    (_x, _y, normal), origin = frame
    length = math.sqrt(sum(v*v for v in normal))
    if not math.isfinite(length) or length < 1e-12 or not all(math.isfinite(v) for v in origin):
        return False
    normal = tuple(v / length for v in normal)
    offset = sum(n * t * 1000 for n, t in zip(normal, origin))
    for n, d in planes:
        dot = sum(a*b for a, b in zip(normal, n))
        if abs(abs(dot) - 1) < 1e-8 and abs(offset - math.copysign(1.0, dot) * d) < 1e-3:
            return True
    return False


def _plane_source_rank(source):
    # A reference before the sketch can belong to the preceding feature. When
    # both frames fit the box equally, prefer the sketch's own recorded plane.
    return 1 if source.startswith("plane reference before it:") else 0


def _dead_end(stuck, pc, ac, rc):
    """The recorded dead end these choices run into, if any."""
    return next((s for s in stuck if all(pc[j] == v for j, v in s["frames"])
                 and all(rc[j] == v for j, v in s["revolves"])
                 and all(ac.get(k) == v for k, v in s["arcs"])), None)


def _turned_arcs(sk, plane, unsettled, edges):
    """Of the arcs whose way round the file doesn't settle, those the part's own edges show the
    other way round: an edge level with the sketch runs on the arc's circle at some height, and
    only beside the arc as drawn. An arc with edges both ways or none keeps its way."""
    from .sketchread import _arc_ends
    (x, y, normal), t = plane[:2]
    full = 2 * math.pi
    out = []
    for n in unsettled:
        a, c, ctr = sk.arcs[n]
        a, c = _arc_ends(sk, a, c, ctr, n)
        if not all(p in sk.points for p in (a, c, ctr)):
            continue
        (cx, cy), (ax, ay), (bx, by) = sk.points[ctr], sk.points[a], sk.points[c]
        radius, start = math.hypot(ax - cx, ay - cy) * 1000, math.atan2(ay - cy, ax - cx)
        sweep = (math.atan2(by - cy, bx - cx) - start) % full
        if radius < 1e-3:
            continue
        slack = 0.02 / radius
        centre = [(t[i] + cx * x[i] + cy * y[i]) * 1000 for i in range(3)]
        on = beside = 0
        for edge in edges:
            at = [[sum((w[i] - centre[i]) * axis[i] for i in range(3)) for axis in (x, y, normal)] for w in edge[:3]]
            if any(abs(math.hypot(u, v) - radius) > 0.02 or abs(h - at[0][2]) > 0.02 for u, v, h in at):
                continue
            for u, v, _h in at:
                turn = (math.atan2(v, u) - start) % full
                on += slack < turn < sweep - slack
                beside += sweep + slack < turn < full - slack
        if not on and beside:
            out.append(n)
    return out


def _outline_on_edges(sk, plane, height, edges):
    """How much of a sketch's outline, moved `height` mm along its normal, lies on the part's own
    edges (mm; an arc or circle by the chords of the edges on it)."""
    (x, y, normal), t = plane[:2]
    t = [t[i] + height / 1000 * normal[i] for i in range(3)]
    total = _along_edges(sk, ((x, y, normal), t, ""), edges)
    P = sk.points
    round_ = [(P[c], math.dist(P[a], P[c])) for n, (a, _b, c) in enumerate(sk.arcs)
              if n not in sk.construction_arcs and n not in sk.arc_construction and a in P and c in P]
    round_ += [(P[c], r) for n, (c, r) in enumerate(sk.circles) if n not in sk.construction_circles and c in P]
    for (u, v), r in round_:
        centre = [(t[i] + u * x[i] + v * y[i]) * 1000 for i in range(3)]
        for p, q, m in (edge[:3] for edge in edges):
            at = [[sum((w[i] - centre[i]) * axis[i] for i in range(3)) for axis in (x, y, normal)] for w in (p, q, m)]
            if all(abs(h) < 0.02 and abs(math.hypot(a, b) - r * 1000) < 0.02 for a, b, h in at):
                total += math.dist(p, m) + math.dist(m, q)
    return total


def _sweep_options(sk_list, shown=None):
    """Try the ways round the part's own edges show (`shown`), then the recorded preference, then
    bounded alternatives for unresolved arcs."""
    from .sketchread import unsettled_arcs
    arcs = [(f.name, unsettled_arcs(f.sketch)) for f in sk_list]
    arcs = [(name, indices) for name, indices in arcs if indices]
    if not arcs:
        return [{}]
    out = [shown, {}] if shown else [{}]
    out.append({"sweeps:" + name: frozenset(indices) for name, indices in arcs})
    for name, indices in arcs:
        out.append({"sweeps:" + name: frozenset(indices)})
        if len(indices) > 1:
            for n in indices:
                if len(out) >= 32:
                    break
                out.append({"sweeps:" + name: frozenset([n])})
        if len(out) >= 32:
            break
    unique, seen = [], set()
    for option in out:
        key = tuple(sorted((name, tuple(sorted(v))) for name, v in option.items()))
        if key not in seen:
            seen.add(key)
            unique.append(option)
    return unique


def _profile_key(f, choices, picked) -> tuple:
    """The sketch an extrusion's profile comes from as these choices draw it. Whether it closes
    depends on nothing else: not on its plane, its direction, its ends or the solid before it."""
    profile = f":{f.profile}"
    own = ("drop:" + f.name, "thin:" + f.name, "outer:" + f.name)
    parts = [(k, repr(v)) for k, v in picked.items() if k.endswith(profile) or k in own]
    parts += [(k, repr(sorted(v))) for k, v in choices.items() if k.endswith(profile) and k.startswith(("arcs:", "sweeps:"))]
    return f.name, tuple(sorted(parts))


def _sides_unknown(f, r) -> bool:
    """Whether SolidCraft has no region with the sides this profile gives: it knows some by their
    curves alone."""
    sides = tuple(f"unknown profile {side} `" for side in ("inside", "outside", "left of", "right of", "both sides of"))
    return bool(getattr(f, "regions", None) is not None and r and any(str(e).startswith(sides) for e in r.get("errors") or []))


def _never_closes(f, r) -> bool:
    """Whether SolidCraft found no closed region in this profile."""
    return bool(f.profile and r and any(str(e).startswith(f"{f.profile} has no closed profiles") for e in r.get("errors") or []))


def _search(name, feats, extr, revs, sk_list, options, rev_opts, path, cli, ref, constraints, ref_path, guided=False):
    """Try the candidates the file leaves open (sketch planes, revolve axes and sides, extrude
    directions); the first design whose rebuild matches `ref`, or None."""
    tries = 0
    done = set()
    # the choices a search stopped short with: each arc choice, frame and revolve choice made
    # before the feature it stopped at. What is built up to there depends only on those, so
    # whatever is chosen later stops there too
    stuck: list = []
    # arcs whose centre the file leaves open: none turned first, then each sketch's alone, then all
    alts = [f for f in sk_list if f.sketch.alt_centres]
    arc_opts = [{}]
    for f in alts:
        arc_opts.append({"arcs:" + f.name: frozenset(f.sketch.alt_centres)})
        if len(f.sketch.alt_centres) > 1:
            for n in f.sketch.alt_centres:
                arc_opts.append({"arcs:" + f.name: frozenset([n])})
    if len(alts) > 1:
        arc_opts.append({"arcs:" + f.name: frozenset(f.sketch.alt_centres) for f in alts})
    # every part is built in sequence: each extrude tried every way it changes the solid, as a
    # boss or a cut where its kind is open, from a face of the body so far, without a stray loop,
    # its direction chosen as it is built
    # each sketch's planes, those that put its points inside the part's box first (a sketch on a
    # face of the part lies on the part; a cut's outline may reach past it, so it only orders)
    def outside(f, k):
        if not ref or not ref.get("lo"):
            return 0
        (x, y, _n), t = f.sketch.planes[k][0], f.sketch.planes[k][1]
        tol = REL * max(max(h - lo for lo, h in zip(ref["lo"], ref["hi"])), 1.0) + 1e-6
        n_out = 0
        for u, v in _drawn_points(f.sketch):
            w = [(t[i] + u * x[i] + v * y[i]) * 1000 for i in range(3)]
            n_out += any(w[i] < ref["lo"][i] - tol or w[i] > ref["hi"][i] + tol for i in range(3))
        return n_out
    from .extrudeends import depth_misfit
    from .profile_candidates import overlapping_circle_drops
    from .sketchread import unsettled_arcs
    next_sketches = {f.profile for f in feats if f.kind in ('boss', 'cut') and f.end_type == 2}
    needs_edges = any((len(f.sketch.planes) > 1 and f.sketch.lines)
                      or overlapping_circle_drops(f.sketch) or unsettled_arcs(f.sketch)
                      or f.name in next_sketches for f in sk_list)
    # (a circular pattern's way round isn't read: the reference's edges tell it)
    needs_edges = needs_edges or any(f.kind == "pattern" and len(_recorded_patterns(f.pattern)) > 1 for f in feats)
    needs_edges = needs_edges or any(f.kind in ("fillet", "chamfer") for f in feats)
    edges = _reference_edges(cli, ref_path) if needs_edges else []
    needs_planes = any(f.name in next_sketches and len(f.sketch.planes) > 1 for f in sk_list)
    reference_planes = _reference_planes(cli, ref_path) if needs_planes else []
    # the part's own round faces, where a sketch with circles or arcs has more than one plane
    from . import fillets
    faces = []
    if ref_path and os.path.isfile(ref_path) and any(len(f.sketch.planes) > 1 and (f.sketch.circles or f.sketch.arcs) for f in sk_list):
        with open(ref_path, encoding="utf-8") as fh, tempfile.TemporaryDirectory(prefix="sw2sc-faces-") as work:
            faces = fillets.body_faces(json.load(fh), cli, work) or []

    def frame_rank(f, k):
        hole = any(g.kind == "hole" and g.profile == f.name for g in feats)
        tab = any(g.kind == "sheettab" and g.profile == f.name for g in feats)
        aligned = -int(10 * _along_edges(f.sketch, f.sketch.planes[k], edges) + 0.5) if edges and not hole and not tab else 0
        frame = (f.sketch.planes[k][0], f.sketch.planes[k][1])
        # a cut's outline may well reach past the part, so where enough of its lines lie along the
        # part's own edges, those say more than its points beside it
        users = [g for g in feats if g.kind != "sketch" and g.profile == f.name]
        cut_only = bool(users) and all(g.kind == "cut" and not g.alt_kind for g in users)
        on_edges = aligned if cut_only and -aligned >= _line_length(f.sketch) else 0
        center_rank = not _first_extrude_plane_matches(feats, f.name, frame)
        unsupported = (not _plane_has_reference_support(frame, reference_planes)
                       if f.name in next_sketches and reference_planes else False)
        # the ends of an extrusion's own depth say which plane it starts from
        unrecorded = depth_misfit(feats, f.name, frame)
        # circles and arcs drawn where the part has a round face of that size about their axis
        extruded = any(g.kind in ("boss", "cut") for g in users)
        off_rounds = -_on_rounds(f.sketch, frame, faces) if extruded and faces else 0
        worked_out = f.sketch.planes[k][2] != "the sketch's transform"
        return ((unrecorded, unsupported), worked_out, center_rank, _end_face_plane_rank(feats, f.name, f.sketch.planes[k][2]), off_rounds, on_edges, outside(f, k), aligned,
                _plane_source_rank(f.sketch.planes[k][2]) if guided else 0)
    plane_orders = [sorted(range(len(f.sketch.planes)), key=lambda k, f=f: frame_rank(f, k)) for f in sk_list]
    shown = {"sweeps:" + f.name: frozenset(turned) for f, order in zip(sk_list, plane_orders) if order and edges
             for turned in [_turned_arcs(f.sketch, f.sketch.planes[order[0]], unsettled_arcs(f.sketch), edges)] if turned}
    sweep_opts = _sweep_options(sk_list, shown)
    plane_sets = _PlaneChoices(plane_orders, guided)
    turns = [{**centres, **sweeps} for centres in arc_opts for sweeps in sweep_opts]
    for pc in plane_sets:
        # the last sketch whose frame has to change for any of the arc and revolve choices to get
        # further than these did; None where one got through
        all_stuck = -1
        for ac in turns:
            revolve_sets = _Product(rev_opts)
            for rc in revolve_sets:
                if __import__("time").time() > _deadline[0] or _shut["hopeless"]:
                    return None
                key = (pc, tuple(sorted((k, tuple(sorted(v))) for k, v in ac.items())), rc)
                if key in done:
                    continue          # directions are chosen in _sequential: once per plane/arc/revolve choice
                dead = _dead_end(stuck, pc, ac, rc)
                if dead is None:
                    tries += 1
                    if tries > MAX_TRIES:
                        return None
                    choices = dict(ac, **{f.name: (options[0], None) for f in extr})
                    choices.update({f.name: c for f, c in zip(revs, rc)})
                    planes = {f.name: i for f, i in zip(sk_list, pc)}
                    done.add(key)
                    # features in order: each extrude only the ways it changes the solid, each
                    # fillet or chamfer on the edges that fit (one pass, not every combination)
                    reach = [-1]
                    for d in _sequential(name, feats, dict(choices), planes, constraints, cli, os.path.dirname(path), ref, reach, edges):
                        with open(path, "w", encoding="utf-8") as fh:
                            json.dump(d, fh)
                        if _whole_match(cli, d, path, ref, ref_path):
                            return d
                        tries += 1
                        if tries > MAX_TRIES:
                            return None
                    if not 0 <= reach[0] < len(feats) or __import__("time").time() > _deadline[0]:
                        all_stuck = None
                        continue
                    # (its own profile's frame and its own axis with those before it)
                    before = {x.name for x in feats[:reach[0] + 1]}
                    dead = {"frames": [(j, pc[j]) for j, f in enumerate(sk_list) if f.name in before],
                            "revolves": [(j, rc[j]) for j, f in enumerate(revs) if f.name in before],
                            "arcs": [(k, ac.get(k)) for k in sorted({k for t in turns for k in t}) if k.split(":", 1)[1] in before]}
                    stuck.append(dead)
                if all_stuck is not None:
                    all_stuck = max([all_stuck] + [j for j, _k in dead["frames"]])
                revolve_sets.skip_past(max([j for j, _c in dead["revolves"]], default=-1))
        if all_stuck is not None:
            plane_sets.skip_past(all_stuck)
    return None


MAX_FILLET_CHOICES = 10


def _first_extrude_plane_matches(feats, sketch, frame):
    """Use a recorded box centre to prefer a first blind extrusion's plane."""
    f = next((x for x in feats if x.kind not in ("sketch", "plane", "absorbed", "sheetrule")), None)
    if (not f or f.kind != "boss" or f.profile != sketch or f.through_all or f.both_ways or f.end_type in (2, 3, 4, 5)
            or f.bbox_center_mm is None or not f.depth_mm or not math.isfinite(f.depth_mm) or f.depth_mm <= 0):
        return False
    (_x, _y, normal), origin = frame
    norm = math.sqrt(sum(x*x for x in normal))
    if not math.isfinite(norm) or norm < 1e-9 or sum(abs(x) / norm > 1e-9 for x in normal) != 1:
        return False
    offset = sum((c - o*1000) * n for c, o, n in zip(f.bbox_center_mm, origin, normal)) / norm
    half = 0.0 if f.mid_plane else f.depth_mm / 2.0
    return abs(abs(offset) - half) <= max(0.05, f.depth_mm * 1e-5)


def _first_extrude_directions(feats, sketch, frame):
    """Order directions using the sign of a corroborated box centre."""
    normal_order = ("positive", "negative", "symmetric")
    if not _first_extrude_plane_matches(feats, sketch, frame):
        return normal_order
    f = next(x for x in feats if x.kind not in ("sketch", "plane", "absorbed", "sheetrule"))
    (_x, _y, normal), origin = frame
    offset = sum((c - o*1000) * n for c, o, n in zip(f.bbox_center_mm, origin, normal))
    return ("negative", "positive", "symmetric") if not f.mid_plane and offset < -0.05 else normal_order


def _on_rounds(sk, frame, faces) -> int:
    """How many of a sketch's circles and arcs, on `frame`, lie about the axis of a cylinder of the
    same radius among `faces`."""
    (x, y, n), t = frame
    rounds = [(sk.points[c], r) for i, (c, r) in enumerate(sk.circles)
              if i not in sk.construction_circles and c in sk.points]
    rounds += [(sk.points[c], math.hypot(sk.points[a][0] - sk.points[c][0], sk.points[a][1] - sk.points[c][1]))
               for i, (a, _b, c) in enumerate(sk.arcs)
               if i not in sk.construction_arcs and i not in sk.arc_construction and a in sk.points and c in sk.points]

    def about(c, r, cyl):
        if abs(cyl["radius"] - r * 1000) > 0.01:
            return False
        d = [(t[i] + c[0] * x[i] + c[1] * y[i]) * 1000 - cyl["origin"][i] for i in range(3)]
        along = sum(a * b for a, b in zip(d, cyl["axis"]))
        off = math.sqrt(max(sum(v * v for v in d) - along * along, 0.0))
        return abs(sum(a * b for a, b in zip(cyl["axis"], n))) > 1 - 1e-6 and off < 0.01

    return sum(any(f.get("cylinder") and about(c, r, f["cylinder"]) for f in faces) for c, r in rounds)


def _end_face_plane_rank(feats, sketch, source):
    """Prefer a recorded face frame to an inferred offset for an end reference."""
    if not any(f.kind in ("boss", "cut") and getattr(f, "profile", None) == sketch and getattr(f, "end_face", None)
               and f.end_type in (4, 5) for f in feats):
        return 0
    first = next((f for f in feats if f.kind not in ("sketch", "plane", "absorbed", "sheetrule")), None)
    first_sk = next((f.sketch for f in feats if first and f.name == first.profile and f.sketch), None)
    sk = next((f.sketch for f in feats if f.name == sketch and f.sketch), None)
    if not first_sk or not sk or not any(_first_extrude_plane_matches(feats, first.profile, p[:2]) for p in first_sk.planes):
        return 0
    face_source = lambda how: how.startswith(("face it is on", "face the sketch is on"))
    direct = lambda how: face_source(how) and "its offset in the plane's axes" not in how
    has_direct = any(direct(p[2]) for p in sk.planes)
    return int(has_direct and face_source(source) and "its offset in the plane's axes" in source)


def _prefix_center_matches(f, r):
    """Compare the recorded feature center with the rebuilt prefix's box center."""
    if f.kind not in ("boss", "cut") or f.bbox_center_mm is None or not r:
        return None
    center, lo, hi = f.bbox_center_mm, r.get("lo"), r.get("hi")
    if (not isinstance(center, (tuple, list)) or not isinstance(lo, (tuple, list))
            or not isinstance(hi, (tuple, list)) or not len(center) == len(lo) == len(hi) == 3
            or not all(isinstance(x, (int, float)) and math.isfinite(x) for x in (*center, *lo, *hi))
            or any(h < l for l, h in zip(lo, hi))):
        return None
    size = max(1., *(h - l for l, h in zip(lo, hi)))
    tol = max(.05, size * 1e-5)
    return all(abs(l + (h - l) * .5 - c) <= tol for c, l, h in zip(center, lo, hi))


def _temporary_box_matches_record(feats, planes, f, r, can_trim):
    """Allow a matching recorded prefix box while a later cut can trim it."""
    if not can_trim or _prefix_center_matches(f, r) is not True:
        return False
    first = next((x for x in feats if x.kind not in ("sketch", "plane", "absorbed", "sheetrule")), None)
    if not first or not first.profile:
        return False
    sk = next((x.sketch for x in feats if x.name == first.profile and x.sketch), None)
    choice = planes.get(first.profile, 0)
    if not sk or not 0 <= choice < len(sk.planes):
        return False
    frame = sk.planes[choice][:2]
    return _first_extrude_plane_matches(feats, first.profile, frame)


def _can_trim_after(feats, f):
    """Whether later records can remove material from this prefix."""
    at = next((i for i, x in enumerate(feats) if x is f), None)
    if at is None:
        return False
    prior_cut = any(x.kind in ("cut", "hole") for x in feats[:at + 1])
    trims = ("cut", "hole", "revcut", "sweepcut", "loftcut", "fillet", "chamfer", "draft", "sheetconvert", "deletebody", "thicken", "split", "surfcut", "combine",
             "sheetbase", "sheettab", "sheetedge", "sheetcorner", "sheetclose", "sheetfold")
    return any(x.kind in trims or getattr(x, "alt_kind", None) == "cut"
               or (x.kind in ("pattern", "mirror") and prior_cut) for x in feats[at + 1:])


def _named_end_faces(f, feats, design, faces):
    """Faces on the source feature named by an extrusion's end reference."""
    if not f.end_face or f.end_type not in (4, 5):
        return []
    from . import fillets
    kind, fid, v = f.end_face
    sources = [x for x in feats if x.fid == fid]
    if len(sources) != 1:
        return []
    source = sources[0]
    source_id = next((g["id"] for g in design["features"] if g["name"] == source.name), None)
    if source_id is None:
        return []
    result = []
    for face in faces:
        name = face.get("name")
        pair = fillets._faces(name + "|" + name, design) if name else None
        if not pair or pair[0][0:2] != (kind, source_id):
            continue
        if kind == "end" and source.kind in ("boss", "cut", "revolve", "revcut"):
            ends = {0: ("start", "bottom"), 1: ("top", "end")}
            if v not in ends or pair[0][2] not in ends[v]:
                continue
        point = face.get("point")
        if not isinstance(point, list) or len(point) != 3 or not all(isinstance(n, (int, float)) and math.isfinite(n) for n in point):
            continue
        if not any(x["point"] == point for x in result):
            result.append(face)
    # Side numbers are an ordering hint. Sketch and face numbering can differ.
    if kind == "side":
        def rank(face):
            name = face["name"]
            pair = fillets._faces(name + "|" + name, design)
            return not pair or pair[0][2] != f"l{v}"
        result.sort(key=rank)
    return result


def _named_end_points(f, feats, design, faces):
    return [face["point"] for face in _named_end_faces(f, feats, design, faces)[:8]]


def _extrusion_axis(f, feats, planes):
    sk = next((x.sketch for x in feats if x.name == f.profile and x.sketch), None)
    if not sk or not sk.planes:
        return None
    (_, _, normal), origin = sk.planes[min(planes.get(f.profile, 0), len(sk.planes)-1)][:2]
    if not all(math.isfinite(v) for v in (*normal, *origin)) or abs(sum(v*v for v in normal)-1) > 1e-8:
        return None
    return normal, [v*1000 for v in origin]


def _face_axis_offset(face, axis):
    normal, origin = axis
    m, p = face.get("plane_normal"), face.get("point")
    if (not isinstance(m, list) or not isinstance(p, list) or len(m) != 3 or len(p) != 3
            or not all(isinstance(v, (int, float)) and math.isfinite(v) for v in m+p)):
        return None
    norm = math.sqrt(sum(v*v for v in m))
    if norm < 1e-12 or abs(abs(sum(x*y for x, y in zip(normal, m)))/norm-1) > 1e-8:
        return None
    value = sum(normal[k]*(p[k]-origin[k]) for k in range(3))
    return value if math.isfinite(value) else None


def _named_end_offsets(f, feats, design, faces, axis):
    """Filter for parallel planes before applying the candidate bound."""
    result = []
    for face in _named_end_faces(f, feats, design, faces):
        value = _face_axis_offset(face, axis)
        if value is not None and not any(abs(v-value) < 1e-6 for v in result):
            result.append(value)
            if len(result) == 8:
                break
    return result


def _end_offsets(f):
    if f.end_type == 5:
        if not f.depth_mm or not math.isfinite(f.depth_mm) or f.depth_mm <= 0:
            return ()
        return (-f.depth_mm, f.depth_mm)
    return (0.,)


def _named_end_spans(f, feats, design, faces, planes):
    """Project named planar faces from the sketch plane before trying inferred starts."""
    axis = _extrusion_axis(f, feats, planes)
    if axis is None:
        return []
    result = []
    for end in _named_end_offsets(f, feats, design, faces, axis):
        for off in _end_offsets(f):
            signed = end+off
            if abs(signed) < 1e-6:
                continue
            direction, span = ("positive" if signed > 0 else "negative"), abs(signed)
            if not any(d == direction and abs(v-span) < 1e-6 for d, v in result):
                result.append((direction, span))
    return result


def _named_end_pairs(f, feats, design, faces, planes):
    """Pair parallel prefix faces with named ends, distributing the bound across ends."""
    axis = _extrusion_axis(f, feats, planes)
    if axis is None:
        return []
    ends = _named_end_offsets(f, feats, design, faces, axis)
    starts = []
    for face in faces:
        value = _face_axis_offset(face, axis)
        if value is not None and abs(value) > 1e-6 and not any(abs(v-value) < 1e-6 for v in starts):
            starts.append(value)
    starts.sort(key=abs)
    result = []
    for start in starts[:8]:
        for end in ends:
            for off in _end_offsets(f):
                signed = (end+off)-start
                if abs(signed) < 1e-6:
                    continue
                direction, span = ("positive" if signed > 0 else "negative"), abs(signed)
                if not any(d == direction and abs(v-span) < 1e-6 and abs(t-start) < 1e-6 for d, v, t in result):
                    result.append((direction, span, start))
                    if len(result) == 12:
                        return result
    return result


def _anchored_end_pair(f, feats, design, faces, planes):
    """Find opposing parallel sides of the explicitly named source feature."""
    if not f.end_face or f.end_face[0] != "side" or f.end_type != 4:
        return None
    from . import fillets
    axis = _extrusion_axis(f, feats, planes)
    if axis is None:
        return None
    def face_ref(face):
        name = face.get("name")
        pair = fillets._faces(name + "|" + name, design) if name else None
        return pair[0] if pair else None
    end = next((x for x in _named_end_faces(f, feats, design, faces)
                if face_ref(x) and face_ref(x)[2] == f"l{f.end_face[2]}" and _face_axis_offset(x, axis) is not None), None)
    if end is None:
        return None
    end_offset = _face_axis_offset(end, axis)
    if abs(end_offset) < 1e-6:
        return None
    source_id = face_ref(end)[1]
    n = end["plane_normal"]
    starts = []
    for face in faces:
        ref = face_ref(face)
        if not ref or ref[:2] != ("side", source_id):
            continue
        start = _face_axis_offset(face, axis)
        if start is None or abs(start) < 1e-6 or start*end_offset <= 0 or abs(start) >= abs(end_offset)-1e-6:
            continue
        m = face["plane_normal"]
        norm = math.sqrt(sum(v*v for v in n) * sum(v*v for v in m))
        if norm < 1e-12 or sum(a*b for a, b in zip(n, m))/norm > -1+1e-8:
            continue
        starts.append(start)
    if not starts:
        return None
    start = min(starts, key=abs)
    signed = end_offset-start
    direction = lambda v: "positive" if v > 0 else "negative"
    return ((direction(end_offset), abs(end_offset)), (direction(signed), abs(signed), start))


def _prefer_paired_prefix(plain, pair):
    def valid(r):
        return (r and not r.get("errors") and r.get("volume") and r.get("area") is not None
                and r.get("lo") is not None and r.get("hi") is not None and r.get("com") is not None)
    if not valid(pair):
        return False
    return not valid(plain) or geometry_key(plain) != geometry_key(pair)


def _profile_plane_alternatives(feats, f, planes):
    """Other recorded frames for a profile unused by an earlier operation.

    Changing a shared profile after it contributed to the prefix would
    invalidate that prefix. Such profiles remain in the outer plane search.
    """
    if not f.profile:
        return []
    at = next((i for i, g in enumerate(feats) if g is f), None)
    if at is None or any(f.profile in (g.profile, g.path) for g in feats[:at] if g.kind != "sketch"):
        return []
    sk = next((g.sketch for g in feats if g.name == f.profile and g.kind == "sketch"), None)
    if not sk:
        return []
    current = (planes or {}).get(f.profile, 0)
    return [i for i in range(len(sk.planes)) if i != current]


def _extrude_order(f, directions):
    """Try a decoded equal-sided boss at its recorded span before one-sided alternatives."""
    if not f.mid_plane and _both_ways_spans(f):
        return ("symmetric", "positive", "negative")
    return directions


def _extrude_spans(f, direction, end_spans, spans):
    recorded = _both_ways_spans(f) if direction == "symmetric" and not f.mid_plane else None
    span = recorded.get(direction) if recorded else None
    result = ([span] if span is not None else []) + [v for dr, v in end_spans if dr == direction] + [None]
    other = spans.get(direction)
    if other is not None and other > 1e-6 and other != span:
        result.append(other)
    return result


def _extrude_attempts(f, named_spans, named_pairs, ops, sides, drops, outlines, attempts, prefer_pair=False):
    """Dispatch named spans and pairs before the remaining extrusion choices."""
    from itertools import chain
    default_outer = False if False in outlines else outlines[0]
    named_first = ((direction, ops[0], None, None, sides[0], span, None, drops[0], False, default_outer)
                   for direction, span in named_spans[:1] if not f.mid_plane and not f.through_all)
    paired_first = ((direction, ops[0], None, None, sides[0], span, start, drops[0], False, default_outer)
                    for direction, span, start in named_pairs[:1] if not f.mid_plane and not f.through_all)
    paired_rest = ((direction, ops[0], None, None, sides[0], span, start, drops[0], False, default_outer)
                   for direction, span, start in named_pairs[1:] if not f.mid_plane and not f.through_all)
    paired_other = ((direction, op, None, None, side, span, start, drop, False, outer)
                    for direction, span, start in named_pairs if not f.mid_plane and not f.through_all
                    for op in ops for side in sides for drop in drops for outer in outlines
                    if (op, side, drop, outer) != (ops[0], sides[0], drops[0], default_outer))
    named_other = ((direction, op, None, None, side, span, None, drop, False, outer)
                   for direction, span in named_spans if not f.mid_plane and not f.through_all
                   for op in ops for side in sides for drop in drops for outer in outlines
                   if (direction, span) != named_spans[0] or (op, side, drop, outer) != (ops[0], sides[0], drops[0], default_outer))
    first = chain(paired_first, named_first) if prefer_pair else chain(named_first, paired_first)
    for attempt in chain(first, paired_rest, paired_other, named_other, attempts):
        opt, _op, to, _off, _side, span, start, drop, flipped, _outer = attempt
        if flipped and (to is not None or drop is not None):
            continue
        if to is not None and (opt == "symmetric" or span is not None):
            continue
        # A start and a span can coexist only for a pair derived from named
        # parallel faces. Ordinary start candidates still require no span.
        if start is not None and (to is not None or (span is not None and (opt, span, start) not in named_pairs)):
            continue
        if drop is not None and to is not None:
            continue
        yield attempt


def _split_face_tools(f, feats, choices, planes, constraints, picked, name, cli, tmp):
    """Resolve a named tool face on the independently rebuilt prefix.

    A side's SolidWorks index does not identify our sketch curve. Only a unique
    surface, or coplanar fragments of one plane, can be resolved without guessing.
    """
    if not f.mirror_face:
        return []
    from . import fillets
    kind, fid, v = f.mirror_face
    sources = [x for x in feats if x.fid == fid]
    if len(sources) != 1:
        return []
    source = sources[0]
    end = next((i for i, x in enumerate(feats) if x.name == f.name), len(feats))
    prefix = feats[:end]
    if any(x.kind.startswith("sheet") or x.kind == "thicken" for x in prefix):
        rule = next((x for x in feats if x.kind == "sheetrule"), None)
        if rule and rule not in prefix:
            prefix = [*prefix, rule]
    d = features.design(name, prefix, choices, planes, constraints, picked, f.name)
    d.pop("pending", None)
    feature_id = next((g["id"] for g in d["features"] if g["name"] == source.name), None)
    if feature_id is None:
        return []
    faces = []
    for face in _body_faces(cli, d, tmp):
        named = face.get("name")
        pair = fillets._faces(named + "|" + named, d) if named else None
        if not pair or pair[0][0] != kind or pair[0][1] != feature_id:
            continue
        if kind == "end" and source.kind in ("boss", "cut", "revolve", "revcut"):
            ends = {0: ("start", "bottom"), 1: ("top", "end")}
            if v not in ends or pair[0][2] not in ends[v]:
                continue
        faces.append(face)
    if not faces:
        return []
    if any(not face.get("plane_normal") for face in faces):
        if len(faces) != 1:
            return []
        face = faces[0]
        point = face.get("point")
        if not face.get("surface_type") or face["surface_type"] == "plane" or not point or len(point) != 3 or not all(math.isfinite(c) for c in point):
            return []
        result = _evaluate_design(cli, d, tmp)
        bodies = (result or {}).get("bodies") or []
        if not result or result.get("errors") or len(bodies) != 1:
            return []
        return [{"tool": {"body": bodies[0], "point": list(point)}}]

    out = []
    for face in faces:
        n = face["plane_normal"]
        a = (1.0, 0.0, 0.0) if abs(n[0]) < 0.9 else (0.0, 1.0, 0.0)
        dot = sum(p * q for p, q in zip(a, n))
        x = [p - dot * q for p, q in zip(a, n)]
        length = sum(c * c for c in x) ** 0.5
        if not length:
            return []
        x = [c / length for c in x]
        y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]]
        pl = {"origin": [round(c, 9) for c in face["centroid"]],
              "x_dir": [round(c, 12) for c in x], "y_dir": [round(c, 12) for c in y]}
        def same_plane(q):
            qn = [q["x_dir"][1]*q["y_dir"][2] - q["x_dir"][2]*q["y_dir"][1],
                  q["x_dir"][2]*q["y_dir"][0] - q["x_dir"][0]*q["y_dir"][2],
                  q["x_dir"][0]*q["y_dir"][1] - q["x_dir"][1]*q["y_dir"][0]]
            return abs(abs(sum(a*b for a, b in zip(n, qn))) - 1) < 1e-8 and abs(
                sum(a*(b-c) for a, b, c in zip(n, face["centroid"], q["origin"]))) < 1e-5
        if not any(same_plane(q) for q in out):
            out.append(pl)
        if len(out) > 1:
            return []
    return [{"plane": pl} for pl in out]


def _mirror_planes(f, feats, choices, planes, constraints, picked, name, cli, tmp):
    """Planes a mirror may be about: those its record names, then the planar faces of the body
    built so far whose SolidCraft name fits the face SolidWorks names (a side or an end face of
    that feature), then every other planar face, then the three planes through the origin."""
    from . import fillets
    out = []

    def add(origin, x, y):
        pl = {"origin": [round(c, 9) for c in origin], "x_dir": [round(c, 12) for c in x], "y_dir": [round(c, 12) for c in y]}
        if pl not in out:
            out.append(pl)
    for (x, y, _n), t in f.mirror_planes:
        add([c * 1000 for c in t], x, y)
    d = features.design(name, feats, choices, planes, constraints, picked)
    d.pop("pending", None)
    faces = _body_faces(cli, d, tmp)
    by_name = {g["name"]: g["id"] for g in d["features"]}
    want = None
    if f.mirror_face:
        kind, fid, _v = f.mirror_face
        src = next((x.name for x in feats if x.fid == fid), None)
        if src in by_name:
            want = (kind, by_name[src])

    def fits(face):
        fc = fillets._faces(face["name"] + "|" + face["name"]) if face.get("name") else None
        return bool(fc and want and fc[0][0] == want[0] and fc[0][1] == want[1])
    planar = [x for x in faces if x.get("plane_normal")]
    for face in sorted(planar, key=lambda x: not fits(x)):
        n = face["plane_normal"]
        a = (1.0, 0.0, 0.0) if abs(n[0]) < 0.9 else (0.0, 1.0, 0.0)
        dot = sum(p * q for p, q in zip(a, n))
        x = [p - dot * q for p, q in zip(a, n)]
        ln = sum(c * c for c in x) ** 0.5
        x = [c / ln for c in x]
        y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]]
        add(face["centroid"], x, y)
    for x, y in (((1, 0, 0), (0, 1, 0)), ((0, 1, 0), (0, 0, 1)), ((0, 0, 1), (1, 0, 0))):
        add((0, 0, 0), x, y)
    return out[:24]
SAME = 1e-6


def _extrude_ops(f, first: bool) -> list:
    """Try a conflicting named operation first, retaining the class as a fallback."""
    alt = getattr(f, "alt_kind", None)
    return (["join" if alt == "boss" else "cut", None]
            if alt in ("boss", "cut") and not first else [None])


def _can_keep_unchanged_extrude(kind: str, operation: str | None) -> bool:
    """An additive feature can lie wholly within the existing solid."""
    return operation == "join" or (operation is None and kind == "boss")


def _may_cut_nothing(f, operation: str | None) -> bool:
    """A Hole Wizard slot can lie outside the body and cut nothing. Its other ways go first: one
    that cuts nothing may be on the wrong plane."""
    return f.kind == "cut" and f.cls == "moHoleWzd_c" and operation != "join"


def _extrude_unchanged(before: float, after: float, kind: str, operation: str | None) -> bool:
    # A small cut can be significant even in a large body. Use a tighter numerical
    # threshold for cuts before deciding whether a candidate removed any material.
    tolerance = SAME if _can_keep_unchanged_extrude(kind, operation) else 1e-10
    return abs(after - before) <= tolerance * max(1.0, abs(before))


def face_moves(f, faces, lo=None, hi=None) -> list:
    """The ways a draft or a move face can have been made, most faces first, found by where its
    faces end up: each flat face of the body so far (`faces`, as model.faces gives them) whose
    plane, drafted by the angle about an axis direction or moved by the distance along its normal,
    is one of the part's own flat faces (`f.final_planes`). A draft: (face points, a point of its
    neutral plane, its pull); the neutral plane is where each face's plane and its drafted plane
    meet, so the faces that share one are one draft. A move face: (face points, +1 out / -1 in)."""
    import math as _m
    fin = f.final_planes
    dot = lambda a, b: sum(x * y for x, y in zip(a, b))  # noqa: E731
    near = lambda a, b: max(abs(x - y) for x, y in zip(a, b)) < 1e-5  # noqa: E731
    size = max([h - l for l, h in zip(lo, hi)] + [1.0]) if lo and hi else 1000.0
    tol = 1e-6 * size + 1e-4
    groups: dict = {}
    if f.kind == "draft":
        t = _m.radians(f.draft_deg)
        for x in faces:
            m, q = x["plane_normal"], x["point"]
            for ax in range(3):
                if abs(m[ax]) > 1e-6:
                    continue
                for s in (1, -1):
                    e = [0.0, 0.0, 0.0]
                    e[ax] = float(s)
                    n = [c * _m.cos(t) + d * _m.sin(t) for c, d in zip(m, e)]
                    for nn, r in fin:
                        if not near(nn, n):
                            continue
                        h = dot(n, [a - b for a, b in zip(r, q)]) / _m.sin(t)   # along the pull
                        level = q[ax] + s * h
                        if lo and hi and not (lo[ax] - tol <= level <= hi[ax] + tol):
                            continue
                        key = (ax, s, round(level, 4))
                        pts = groups.setdefault(key, [])
                        if not any(near(p, q) for p in pts):
                            pts.append(list(q))
        out = []
        for (ax, s, level), pts in sorted(groups.items(), key=lambda kv: -len(kv[1])):
            o = [0.0, 0.0, 0.0]
            o[ax] = level
            pull = [0.0, 0.0, 0.0]
            pull[ax] = float(s)
            out.append((pts, o, pull))
        return out
    d = f.move_mm
    strict: dict = {1: [], -1: []}
    loose: dict = {1: [], -1: []}
    for x in faces:
        m, q = x["plane_normal"], x["point"]
        here = dot(m, q)
        stays = any(near(nn, m) and abs(dot(nn, r) - here) < tol for nn, r in fin)
        for sgn in (1, -1):
            if any(near(nn, m) and abs(dot(nn, r) - here - sgn * d) < tol for nn, r in fin):
                loose[sgn].append(list(q))
                if not stays:
                    strict[sgn].append(list(q))
    out = []
    for sgn in (1, -1):
        for pts in (strict[sgn], loose[sgn]):
            if pts and (pts, sgn) not in out:
                out.append((pts, sgn))
    return sorted(out, key=lambda o: (o[0] is not strict[o[1]], -len(o[0])))


def _prefix_design(name, feats, choices, planes, constraints, picked, upto):
    # Pending designs normally retain later sketches for dimension reporting.
    # Those sketches can fail to solve and prevent evaluation of this prefix.
    end = next((i + 1 for i, f in enumerate(feats) if f.name == upto), len(feats))
    from . import thread_profiles
    end = thread_profiles.prefix_end(feats, end)
    prefix = feats[:end]
    # Sheet rules can be recorded after the feature they govern.
    if any(f.kind.startswith("sheet") or f.kind == "thicken" for f in prefix):
        rule = next((f for f in feats if f.kind == "sheetrule"), None)
        if rule and rule not in prefix:
            prefix = [*prefix, rule]
    d = features.design(name, prefix, choices, planes, constraints, picked, upto)
    d.pop("pending", None)
    return d


def _design_before(i, order, name, feats, choices, planes, constraints, picked):
    """The design up to the feature before step `i`'s: the body its end is looked for on. (With no
    last feature given, a design has the features still to come in it too, made in a default way:
    faces that aren't there yet, and a large part built once more for them.)"""
    place = {f.name: n for n, f in reversed(list(enumerate(feats)))}
    at = place.get(order[i].name, 0)
    # (one built out of turn, from further on, has to be in it)
    in_turn = at > 0 and all(place.get(f.name, at) < at for f in order[:i])
    return _prefix_design(name, feats, choices, planes, constraints, picked, feats[at - 1].name if in_turn else None)


def _prefix(name, feats, choices, planes, constraints, picked, upto, cli, tmp):
    d = _prefix_design(name, feats, choices, planes, constraints, picked, upto)
    if not _shut["hopeless"] and _refused_over():
        _shut["hopeless"] = upto
    r = _evaluate_design(cli, d, tmp) if not _shut["hopeless"] else None
    if r:
        errors, built = _REFUSED["fails"].get(upto, ({}, 0))
        if r.get("errors"):
            m = str(r["errors"][0]).split(". ")[0][:700]
            errors[m] = errors.get(m, 0) + 1
        _REFUSED["fails"][upto] = (errors, built + (not r.get("errors")))
    return d, r


_EVALS: dict = {}
_FACES: dict = {}
_DEAD_ENDS: dict = {}   # the searches from a step on that failed, by `_going_on_from`: each
                        # solid's design, its `_solid_key` once asked for, and how far they got


def _going_on_from(i, order, feats, choices, picked, vol, planes):
    """What a search from step `i` on goes by, but for the solid built so far: the planes of the
    sketches still to be used, and every choice made so far except how the cuts before it were made
    (their direction, start and end, which show in that solid alone). None where a feature still to
    come repeats another as it was made, or bends the sheet."""
    done, left = order[:i], order[i:]
    if not done or not left or any(f.kind not in ("boss", "cut", "hole", "fillet", "chamfer") for f in left) \
            or any(f.kind.startswith("sheet") for f in feats):
        return None
    cuts = {f.name for f in done if f.kind == "cut"}

    def made(k):
        what, _, name = k.partition(":")
        return what in ("start", "span", "to", "flipside", "draftout") and name in cuts
    known = [sorted(map(repr, m.items())) for m in picked.get("") or []]
    return repr((i, vol and round(vol, 6), known,
                 sorted((n, k) for n, k in planes.items() if any(f.profile == n for f in left)),
                 sorted((k, repr(v)) for k, v in choices.items() if k not in cuts),
                 sorted((k, repr(v)) for k, v in picked.items() if k and not made(k))))


def _solid_key(d, edges) -> str:
    """A design's solid as the steps after it see it: each edge of its body, by name and place, its
    sketches' curves, its features and parameters. How a cut was made is left out, as in
    `_going_on_from`, and so is the plane of a sketch that only cuts use."""
    def plain(v):
        if isinstance(v, float):
            return round(v * 1e6)
        if isinstance(v, dict):
            return {k: plain(x) for k, x in v.items()}
        return [plain(x) for x in v] if isinstance(v, (list, tuple)) else v

    def cut(f):
        return f["type"] == "extrude" and f.get("operation") == "cut"
    parts = []
    for f in d["features"]:
        if f["type"] == "sketch":
            users = [g for g in d["features"] if g.get("sketch") == f["id"]]
            parts.append([f["id"], f["name"], None if users and all(map(cut, users)) else f.get("plane"),
                          f["sketch"].get("points"), f["sketch"].get("curves")])
        elif cut(f):
            parts.append([f["id"], f["name"], f.get("sketch")])
        else:
            parts.append(f)
    return json.dumps(plain([edges, d.get("params"), parts]), sort_keys=True)


def _moved_after(feats, f) -> bool:
    """Whether a feature after `f` moves a body."""
    return any(x.kind == "move" for x in feats[feats.index(f) + 1:])


def _rounds_fill(f, across: float) -> float | None:
    """The most a fillet or chamfer can add, filling inside corners: none of its edges is longer
    than a circle round the part, `across` wide, and across an edge it fills no more than half the
    square on its size (a fillet in a square corner fills 0.21 of it, a chamfer 0.5)."""
    if not f.edges or f.full_round:
        return None
    size = _round_size(f)
    return None if size is None else len(f.edges) * math.pi * across * size * size / 2


def _round_size(f) -> float | None:
    """The size a round's or chamfer's record gives it: the largest where it has more than one."""
    sizes = [x for x in (f.radius_mm, f.chamfer_mm2, *(r for _name, r in f.variable_radii_mm)) if x is not None]
    if f.radius_mm is not None and f.chamfer_deg is not None:
        sizes.append(f.radius_mm * abs(math.tan(math.radians(f.chamfer_deg))))
    size = max(sizes, default=0.0)
    return size if 0 < size < math.inf else None


def _round_changes(f, lengths) -> float | None:
    """What a fillet or chamfer is likely to add or take at most: its edges as long as the part's
    longest, each corner a little sharper than square. `lengths`: the part's edges, longest first."""
    size = _round_size(f)
    if not f.edges or f.full_round or not lengths or size is None:
        return None
    return sum(lengths[min(k, len(lengths) - 1)] for k in range(len(f.edges))) * size * size * (0.25 if f.kind == "fillet" else 0.5)


def _hole_takes(f, feats) -> float | None:
    """What a hole of a recorded depth is likely to take at most: its widest circle, as deep as it
    is with its tip, at every point it may be drilled at."""
    holes = _holes_only([f], feats)
    size = lambda k: v if isinstance(v := f.hole.get(k), (int, float)) and 0 < v < math.inf else None  # noqa: E731
    if not holes or size("depth") is None or size("diameter") is None:
        return None
    return holes[0][0] * (size("depth") + size("diameter"))


def _copies_nothing_added(order, k) -> bool:
    """Whether a pattern or mirror repeats only what takes material away: no boss, and no fillet
    or chamfer, which may fill a corner."""
    names = _record_sources(order[k], order[:k])
    if not names:
        return False
    return all(any(g.name == n and (g.kind in ("cut", "hole", "revcut", "sweepcut", "loftcut") and g.alt_kind != "boss"
                                    or g.kind in ("pattern", "mirror") and _copies_nothing_added(order, j))
                   for j, g in enumerate(order[:k])) for n in names)


def _only_takes_away(rest) -> bool:
    """Whether these features can only take material away. A fillet or chamfer fills an inside
    corner, and a pattern or mirror may copy a boss: they may add."""
    return all(f.kind in ("sketch", "absorbed", "plane", "hole", "revcut", "sweepcut", "loftcut", "shell", "surfcut")
               or (f.kind == "cut" and getattr(f, "alt_kind", None) != "boss") for f in rest)


def _holes_only(rest, feats):
    """These features where they are holes and nothing else that changes the solid, each as the most
    it can take: the area (mm2) of its circle at its widest, for every point it may be drilled at
    together, and the ways it may run (its sketch's normal on each plane the sketch may lie on;
    none given: any way)."""
    out = []
    for f in rest:
        if f.kind in ("sketch", "absorbed", "plane"):
            continue
        if f.kind != "hole" or "slot_length" in f.hole:
            return None
        wide = [f.hole[k] for k in ("diameter", "cs_diameter", "cb_diameter") if k in f.hole]
        if not wide or not all(isinstance(d, (int, float)) and math.isfinite(d) and d > 0 for d in wide):
            return None
        along = []
        if f.points3d:
            points = len(f.points3d)
        else:
            sk = next((x.sketch for x in feats if x.name == f.profile), None)
            if not sk:
                return None
            # (its sketch's own points, not those of curves, unless it has no other; and the origin)
            on_curve = {p for ln in sk.lines for p in ln} | {p for a in sk.arcs for p in a} | {c[0] for c in sk.circles}
            own = sum(p not in on_curve or p in sk.placed_points for p in sk.points)
            # (one on a 3D sketch's point may run square to the face there instead)
            if not any(plane[2].startswith("a 3D sketch") for plane in sk.planes):
                along = [plane[0][2] for plane in sk.planes]
            points = 1 + (own if own > 1 else len(sk.points))
        out.append((points * math.pi * (max(wide) / 2) ** 2, along))
    return out


def _too_much_for_holes(holes, want, r) -> bool:
    """Whether a build holds more material than the part and these holes, the only features left,
    can't take the rest away: none is longer than the build's box is along it, in each of its
    bodies."""
    if holes is None or not r.get("volume") or not r.get("lo") or not r.get("hi"):
        return False
    size = [h - lo for lo, h in zip(r["lo"], r["hi"])]
    most = sum(area * max((sum(abs(c) * s for c, s in zip(n, size)) / math.hypot(*n) for n in along),
                          default=math.hypot(*size)) for area, along in holes)
    return r["volume"] - most * max(len(r.get("bodies") or []), 1) > want * (1 + REL)


def _dkey(d: dict) -> str:
    return json.dumps(d, sort_keys=True)


def _evaluate_design(cli: str, d: dict, tmp: str):
    """`evaluate` of a design, remembered by its content: the same prefix is asked for again at
    every step of the search, and each evaluation is a kernel call."""
    if past_deadline():
        return None   # the same answer `evaluate` gives: past the budget nothing more is evaluated
    k = _dkey(d)
    if k not in _EVALS:
        p = os.path.join(tmp, "cached-eval.solidcraft")
        with open(p, "w", encoding="utf-8") as fh:
            json.dump(d, fh)
        _EVALS[k] = evaluate(cli, p)
    return _EVALS[k]


def _body_faces(cli: str, d: dict, tmp: str) -> list:
    """`fillets.body_faces` of a design, remembered by its content."""
    if past_deadline():
        return []
    k = _dkey(d)
    if k not in _FACES:
        from . import fillets as _fl
        _FACES[k] = _fl.body_faces(d, cli, tmp) or []
    return _FACES[k]


def outside_loops(sk, plane, ref) -> list:
    """The curves of the sketch's loops that reach past the part's box, the sketch on `plane`."""
    if not ref or not ref.get("lo"):
        return []
    (ax, ay, _n), t = plane[0], plane[1]
    tol = REL * max(max(h - lo for lo, h in zip(ref["lo"], ref["hi"])), 1.0) + 1e-6
    out_ids = []
    for ids, poly in features._loops(sk):
        for u, v in poly:
            w = [(t[k] + u * ax[k] + v * ay[k]) * 1000 for k in range(3)]
            if any(w[k] < ref["lo"][k] - tol or w[k] > ref["hi"][k] + tol for k in range(3)):
                out_ids += ids
                break
    return sorted(set(out_ids))



def _nested_circle_drops(sk):
    """Alternative isolated disks for an unselected concentric-circle sketch."""
    if (any(i not in sk.construction for i in range(len(sk.lines)))
            or any(i not in sk.arc_construction and i not in sk.construction_arcs for i in range(len(sk.arcs)))
            or sk.ellipses or sk.conics or getattr(sk, "splines", ())):
        return []
    circles = [(i, sk.points.get(c), r) for i, (c, r) in enumerate(sk.circles)
               if i not in sk.construction_circles]
    if not 2 <= len(circles) <= 4:
        return []
    center = circles[0][1]
    if center is None or any(p is None or not all(math.isfinite(v) for v in p)
                             or not math.isfinite(r) or r <= 0
                             or math.hypot(p[0] - center[0], p[1] - center[1]) > 1e-9
                             for _i, p, r in circles):
        return []
    by_radius = sorted(circles, key=lambda c: c[2])
    if any(b[2] - a[2] <= 1e-9 for a, b in zip(by_radius, by_radius[1:])):
        return []
    # Three or more rings can yield multiple alternating default regions.
    isolated = by_radius[:1] if len(by_radius) == 2 else by_radius
    return [[f"c{i + 1}" for i, _p, _r in circles if i != keep]
            for keep, _p, _r in isolated]


def _hole_point_sets(sk):
    """Candidate placement sets from distinct sketch points and their record flags."""
    def distinct(pids):
        uniq = {}
        for pid in sorted(pids):
            uniq.setdefault(tuple(round(c, 9) for c in sk.points[pid]), pid)
        return set(uniq.values())
    keep = distinct(sk.points)
    flags = sk.point_flags
    recorded = frozenset(p for p in keep if flags.get(p, 0) != 0)
    away_from_origin = frozenset(p for p in recorded if any(round(c, 9) != 0 for c in sk.points[p]))
    # Higher point flags occur alongside an origin in some placement sketches. Try the
    # recorded non-origin points first when there are multiple placements, then keep all
    # existing candidates, including the origin. The final rebuild still checks the choice.
    preferred = [away_from_origin] if len(away_from_origin) >= 2 and any(flags.get(p, 0) > 2 for p in keep) else []
    # The points the record itself marks as placed by the user come before every guess.
    placed = [frozenset(distinct(p for p in sk.placed_points if p in sk.points))]
    candidates = placed + preferred + [frozenset(p for p in keep if flags.get(p) == 2),
                  frozenset(p for p in keep if flags.get(p) in (1, 2)),
                  frozenset(p for p in keep if flags.get(p) == 1),
                  frozenset(keep),
                  # Some placement sketches also contain an unflagged origin. Retain the
                  # recorded points as an additional candidate, verified by the rebuild.
                  recorded]
    return [s for i, s in enumerate(candidates) if s and s not in candidates[:i]]


def _record_sources(f, built):
    """Return a recorded source list only when all its features are in the prefix."""
    sources = getattr(f, "sources", None) or []
    names = {g.name for g in built}
    return tuple(sources) if sources and all(s in names for s in sources) else None


def _with_originals(sources, built):
    """The features and, for each mirror or pattern among them, what it copies, all the way down,
    in the tree's order: repeating a pattern repeats its original with its copies."""
    names = set(sources)
    for g in reversed(built):
        if g.name in names and g.kind in ("mirror", "pattern"):
            names.update(getattr(g, "sources", None) or [])
    return tuple(g.name for g in built if g.name in names)


def _source_pattern_axes(f, feats, built, planes):
    """Sketch-frame axes shared by every explicitly recorded pattern source.

    A missing profile or conflicting frame leaves the world-axis search alone.
    These directions are candidates and still require the full shape check.
    """
    if f.path or not _record_sources(f, built):
        return []
    by_name = {g.name: g for g in feats}
    frame = None
    for name in f.sources:
        source = by_name.get(name)
        profile = by_name.get(source.profile) if source and source.profile else None
        sk = profile.sketch if profile and profile.kind == "sketch" else None
        choice = (planes or {}).get(profile.name, 0) if sk else 0
        if not sk or not 0 <= choice < len(sk.planes):
            return []
        axes = sk.planes[choice][0][:2]
        if (len(axes) != 2 or any(len(v) != 3 or not all(math.isfinite(x) for x in v) for v in axes)
                or any(abs(math.hypot(*v) - 1) > 1e-9 for v in axes)
                or abs(sum(x*y for x, y in zip(*axes))) > 1e-9):
            return []
        if frame is not None and any(abs(abs(sum(x*y for x, y in zip(a, b))) - 1) > 1e-9
                                     for a, b in zip(frame, axes)):
            return []
        frame = axes
    return [tuple(s*x for x in v) for v in frame for s in (1, -1)] if frame else []


def _same_pattern_axis(a, b):
    return math.dist(a, b) < 1e-9


def _pattern_targets(f, built):
    solid = [g for g in built if g.kind in ("boss", "cut", "hole", "fillet", "chamfer")]
    last_boss = max((i for i, g in enumerate(solid) if g.kind == "boss"), default=0)
    sets = [[g.name for g in solid[-1:]], [g.name for g in solid[last_boss + 1:]],
            [g.name for g in solid[last_boss:]]]
    targets = [tuple(s) for i, s in enumerate(sets) if s and s not in sets[:i]]
    after = [g.name for g in solid[last_boss + 1:] if g.kind in ("cut", "hole")]
    more = [(name,) for name in reversed(after[-4:])]
    if len(after) > 1:
        more.append(tuple(after))
    for s in more:
        if s not in targets:
            targets.append(s)
    if built and built[-1].kind == "mirror" and targets:
        targets.insert(0, targets[0] + (built[-1].name,))
    sources = _record_sources(f, built)
    if sources:
        expanded = _with_originals(sources, built)
        targets = [s for s in targets if s != sources and s != expanded]
        targets = ([expanded] if expanded != sources else []) + [sources] + targets
    return targets


def _mirror_targets(f, built):
    solid = [g for g in built if g.kind in ("boss", "cut", "hole", "fillet", "chamfer")]
    last_boss = max((i for i, g in enumerate(solid) if g.kind == "boss"), default=0)
    sets = [[g.name for g in solid[last_boss + 1:]], [g.name for g in solid[1:]],
            [g.name for g in solid[-1:]]]
    targets = [tuple(s) for i, s in enumerate(sets) if s and s not in sets[:i]] + ["body"]
    sources = _record_sources(f, built)
    if sources:
        # (with what a mirror or pattern among them copies second: no example shows which it is)
        expanded = _with_originals(sources, built)
        first = [sources] + ([expanded] if expanded != sources else [])
        targets = first + [s for s in targets if s not in first]
    if getattr(f, "cls", None) == "moMirrorSolid_c":
        # The record explicitly identifies a whole-body mirror.
        targets = ["body"] + [s for s in targets if s != "body"]
    return targets


def _pattern_skips(pattern):
    """Normalize saved zero-based copy indices, with no second direction as zero."""
    out = []
    for pair in pattern.get("skip") or []:
        if not isinstance(pair, (list, tuple)) or len(pair) < 2:
            continue
        i, j = pair[:2]
        if type(i) is not int or type(j) is not int or i < 0:
            continue
        j = max(0, j)
        if i + j > 0:
            out.append((i, j))
    return out


def _recorded_patterns(pattern):
    """The pattern as its record places it: the direction of each row, or the axis (the way
    round it is not read, so both, and the angle as the step or as the whole)."""
    n = int(pattern.get("count1") or 0)
    if pattern["kind"] == "linear" and pattern.get("dir1"):
        p = {"type": "rectangular", "dir1": [round(c, 12) + 0.0 for c in pattern["dir1"]], "count1": repr(n),
             "spacing1": repr(pattern["spacing1"])}
        if (pattern.get("count2") or 1) > 1:
            if not pattern.get("dir2") or not pattern.get("spacing2"):
                return []
            p.update(dir2=[round(c, 12) + 0.0 for c in pattern["dir2"]], count2=repr(int(pattern["count2"])),
                     spacing2=repr(pattern["spacing2"]))
        return _pattern_variants([p], pattern)
    if pattern["kind"] == "circular" and pattern.get("axis"):
        step = pattern["angle"]
        totals = ([step * (n - 1)] if 1 < n and step * (n - 1) < 360 else []) + [step]
        ways = [{"type": "circular", "origin": [round(c, 9) + 0.0 for c in pattern["origin"]],
                 "axis": [round(s * c, 12) + 0.0 for c in pattern["axis"]], "count": repr(n), "angle": f"{t:g} deg"}
                for t in totals for s in (1, -1)]
        return _pattern_variants(ways, pattern)
    return []


def _pattern_variants(pats, pattern):
    skips = _pattern_skips(pattern)
    if pattern["kind"] == "linear":
        n1, n2 = int(pattern["count1"]), max(1, int(pattern.get("count2") or 1))
        omit = [[[0, a, b]] for a, b in skips if a < n1 and b < n2]
        return [dict(p, skip=omit) for p in pats] if omit else pats
    omit = [[[0, a, 0]] for a, _ in skips if a < int(pattern["count1"])]
    # Try recorded omissions before exhausting the bounded circular-axis search.
    return [dict(p, skip=omit) for p in pats] + pats if omit else pats


def _sequential(name, feats, choices, planes, constraints, cli, tmp, ref=None, progress=None, ref_edges=None):
    """Complete designs, built feature by feature: an extrude takes each direction that changes
    the solid built so far (a boss adds to it, a cut takes from it; a way that does nothing or
    fails is no way SolidWorks built it), a fillet or chamfer each edge set that fits (both
    sides for a one-sided chamfer). Revolves keep the choice in `choices`."""
    from . import fillets
    import math as _m
    sheet_ops = ("sheetbase", "sheettab", "sheetedge", "sheetcorner", "sheetclose", "sheetfold", "sheetconvert", "thicken")
    order = [f for f in feats if f.kind in ("boss", "cut", "revolve", "revcut", "fillet", "chamfer", "hole", "mirror", "thread", "pattern", "dome", "rib", "split",
                                            "sweep", "sweepcut", "loft", "loftcut", "shell", "scale", "draft", "moveface", "surfcut", "deletebody", "combine", *sheet_ops)]
    # a scale changes the solid's size and place: before it, neither the volume bounds nor the
    # part's box say anything about the solid built so far
    first_scale = next((k for k, f in enumerate(order) if f.kind == "scale"), len(order))

    # a through-all boss's depth is unbounded in principle, but it can't add more than its profile
    # swept across the whole part: bound it by the part's extent so the "too small" prune can fire
    # on a body a wrong choice has shrunk (the cylinder reached feature 18 at 78 mm³ against a
    # 36,708 mm³ reference because a through-all pin left adds None). Generous, so no correct body
    # is pruned.
    ext = 0.0
    if ref and ref.get("lo") and ref.get("hi"):
        ext = 2.0 * math.dist(ref["lo"], ref["hi"])

    def most(f):
        """The most an extrude can add or take away: its profile's area (its loops, arcs bulging
        their full half-disc and circles whole, so never less than the truth) times its depth (or,
        for a through-all or depth-unread extrude, the part's extent); None only when the profile
        can't be read."""
        sk = next((x.sketch for x in feats if x.name == f.profile), None)
        if f.kind not in ("boss", "cut") or not sk:
            return None
        from .sketchread import _outer_line_loops
        def loop_area(loops):
            return sum(abs(sum(x1*y2 - x2*y1 for (x1, y1), (x2, y2) in zip(poly, poly[1:] + poly[:1]))) * 0.5e6
                       for _ids, poly in loops)
        # The exterior candidate can be larger than the loops the ordinary
        # reader found at a junction. Keep the pruning bound above both.
        area = max(loop_area(features._loops(sk)), loop_area(_outer_line_loops(sk) or []))
        if f.regions:
            from . import regions
            area = max(area, regions.area(sk, f.regions) * 1e6)
        P = sk.points
        area += sum(_m.pi * (_m.dist(P[a], P[c]) * 1000) ** 2 / 2 for a, _b, c in sk.arcs)
        area += sum(_m.pi * (r * 1000) ** 2 for _c, r in sk.circles)
        # An unread or open profile supplies no upper bound on the extrusion.
        if not math.isfinite(area) or area <= 0:
            return None
        # (a wall may lie outside its profile, and a drafted side leans out of it)
        if f.thin_mm is not None or f.alt_thin_mm is not None or f.draft_deg is not None:
            return None
        # (a depth is the whole length only where the extrude ends by it)
        if f.through_all or f.both_ways or f.end_type not in (None, 0, 6) or not f.depth_mm:
            return area * ext if ext else None
        return area * f.depth_mm * 1.05

    def may_add(k):
        """The most feature k can add, or None where that isn't known."""
        f = order[k]
        if f.kind == "boss" or f.kind == "cut" and f.alt_kind == "boss":
            return most(f)
        if f.kind in ("cut", "hole", "revcut", "sweepcut", "loftcut", "shell") and f.alt_kind in (None, "cut"):
            return 0.0
        if f.kind in ("fillet", "chamfer"):
            return _rounds_fill(f, ext / 2) if ext else None
        if f.kind in ("mirror", "pattern"):
            return 0.0 if _copies_nothing_added(order, k) else None
        return None

    # what the features after each step can still add at most, or None where that isn't known
    each = [may_add(k) for k in range(len(order))]
    adds = [None if None in each[i:] else sum(each[i:]) for i in range(len(order) + 1)]

    # the same as is likely, with what they can take (`unlikely`)
    lengths = sorted((e[3] for e in ref_edges or [] if e[3] and 0 < e[3] < math.inf), reverse=True)

    def likely_change(k):
        """What feature k is likely to add and to take at most, each None where not known."""
        f = order[k]
        if f.kind == "boss":
            return most(f), 0.0 if f.alt_kind is None else None
        if f.kind == "hole":
            return 0.0, _hole_takes(f, feats)
        if f.kind in ("fillet", "chamfer"):
            return (_round_changes(f, lengths),) * 2
        if f.kind in ("cut", "revcut", "sweepcut", "loftcut", "shell"):
            return (most(f) if f.kind == "cut" and f.alt_kind == "boss" else 0.0), None
        if f.kind in ("mirror", "pattern"):
            return (0.0 if _copies_nothing_added(order, k) else None), None
        return None, None
    each = [likely_change(k) for k in range(len(order))]
    likely = [tuple(None if None in x else sum(x) for x in ([e[0] for e in each[i:]], [e[1] for e in each[i:]]))
              for i in range(len(order) + 1)]

    def unlikely(r, i):
        """Whether the features after step i would have to add or take more than is likely: left
        for the second pass, so the search goes back to what is wrong before them, not through
        every way of the last ones."""
        if (first_scale != len(order) and i < first_scale) or volume_apart[i]:
            return False
        add, take = likely[i + 1]
        return (add is not None and r["volume"] + add < ref["volume"] * (1 - REL)
                or take is not None and r["volume"] - take > ref["volume"] * (1 + REL))

    # while a sheet lies unfolded, or a body waits to be moved, the volume may still change by that
    volume_apart = []
    for f in order:
        at = next((k for k, x in enumerate(feats) if x is f), 0)
        unfolded = sum((x.kind == "sheetunfold") - (x.kind == "sheetrefold") for x in feats[:at])
        volume_apart.append(unfolded > 0 or _moved_after(feats, f))

    def reachable(r, i):
        """Can the solid after step i still become the part? The features still to come add at
        most adds[i+1]. (Before a scale the volume says nothing of the part's.)"""
        if not ref or not ref.get("volume") or i >= len(order) or (first_scale != len(order) and i < first_scale) \
                or volume_apart[i]:
            return True
        if adds[i + 1] is not None and (r["volume"] or 0.0) + adds[i + 1] < ref["volume"] * (1 - REL):
            prune(order[i].name, "the body built so far is below what the features still to come could add")
            return False
        return True

    # whether a cut is still to come after step i: material outside the part's box can still go
    # a split still to come may throw away a piece: the build before it can reach past the part
    split_after = [any(x.kind in ("split", "surfcut", "deletebody") for x in feats[feats.index(f) + 1:]) for f in order]
    # (a round or chamfer on the corners that stick out also takes it)
    trim_after = [_can_trim_after(feats, f) for f in order]

    # whether anything still to come after step i can add material (and so grow the solid's box):
    # cuts, holes, fillets, chamfers and shells never reach past the solid they work on
    add_after = [any(x.kind in ("boss", "revolve", "sweep", "loft", "mirror", "pattern", "thread", "dome", "rib", "scale", "import", *sheet_ops)
                     or getattr(x, "alt_kind", None) == "boss" for x in feats[feats.index(f) + 1:]) for f in order]

    takes_only = [_only_takes_away(feats[feats.index(f) + 1:]) for f in order]
    holes_after = [_holes_only(feats[feats.index(f) + 1:], feats) for f in order]
    rounds_gone = {n for n, _m in _REFUSED["left"]}
    for k, f in enumerate(order):
        if f.name in rounds_gone:   # what a round left out would add or take stays missing to the end
            fill = _rounds_fill(f, ext / 2) if ext else None
            for i in range(k + 1, len(order) + 1):
                adds[i] = None if adds[i] is None or fill is None else adds[i] + fill
                likely[i] = tuple(None if a is None or b is None else a + b for a, b in zip(likely[i], each[k]))
            for i in range(k, len(order)):
                takes_only[i], holes_after[i] = False, None
    # a body still to be moved lies elsewhere than in the part: its box says nothing yet
    move_after = [_moved_after(feats, f) for f in order]

    def ok(r, i, active_planes):
        """A partial build that can still become the part: it built, and it lies inside the
        part's box (later bosses only add, fillets and chamfers don't reach past it) unless a
        cut still to come can trim it (an imported blank wider than the part)."""
        nm = order[i].name if i < len(order) else "?"
        if not r or r["errors"] or not r["volume"]:
            prune(nm, "the body built so far did not build (a kernel error, or no volume)")
            return False
        if ref and ref.get("lo") and r.get("lo") and first_scale == len(order) and not (_box["relax"] and trim_after[i]) \
                and not split_after[i] and not move_after[i]:
            size = max(max(h - lo for lo, h in zip(ref["lo"], ref["hi"])), 1.0)
            tol = REL * size
            outside = any(a < b - tol for a, b in zip(r["lo"], ref["lo"])) or any(a > b + tol for a, b in zip(r["hi"], ref["hi"]))
            temporary = outside and _temporary_box_matches_record(feats, active_planes or {}, order[i], r, trim_after[i])
            if outside and not temporary:
                if trim_after[i]:
                    _box["blocked"] = True
                prune(nm, "the body built so far lies outside the part's box")
                return False
        # with only cuts left, a build with less material than the part can't become the part (a
        # wrong choice before its last fillet)
        if ref and ref.get("volume") and i < len(order) and takes_only[i] and r["volume"] < ref["volume"] * (1 - REL):
            prune(nm, "the body built so far has less material than the part and only cuts are left")
            return False
        # with only holes left, nor can one with far more (a cut before them that took too little):
        # the ways of the holes needn't be tried on it
        if ref and ref.get("volume") and i < len(order) and _too_much_for_holes(holes_after[i], ref["volume"], r):
            prune(nm, "the body built so far has more material than the part and the holes left can't take it away")
            return False
        if ref and ref.get("volume") and i < len(order) and not _box["relax"] and unlikely(r, i):
            _box["blocked"] = True
            prune(nm, "the features left are not likely to make up the difference in volume")
            return False
        # with nothing left that adds material, a build that falls short of the part's box can't
        # become the part (a boss read as a cut: the part goes on past it)
        if ref and ref.get("lo") and r.get("lo") and first_scale == len(order) and not add_after[i] and not split_after[i] \
                and not move_after[i]:
            tol = REL * max(max(h - lo for lo, h in zip(ref["lo"], ref["hi"])), 1.0)
            if any(a > b + tol for a, b in zip(r["lo"], ref["lo"])) or any(a < b - tol for a, b in zip(r["hi"], ref["hi"])):
                prune(nm, "the body built so far falls short of the part's box and nothing left adds material")
                return False
        return True

    def step(i, choices, picked, vol, planes):
        """A step of the search, once for each solid built so far: different ways to make its cuts
        often come to the same one, and where no way on from it made the part, none will."""
        late = lambda: __import__("time").time() > _deadline[0] or _shut["hopeless"]  # noqa: E731
        key = _going_on_from(i, order, feats, choices, picked, vol, planes)
        if key is None or late():
            yield from step_on(i, choices, picked, vol, planes)
            return
        key = f"{constraints}|{_box['relax']}|{key}"
        d = features.design(name, feats[:feats.index(order[i - 1]) + 1], choices, planes, constraints, picked, order[i - 1].name)
        solid_of = lambda x: (lambda e: None if e is None else _solid_key(x, e))(fillets._edge_answers(x, cli, tmp))  # noqa: E731
        solid = None
        if _DEAD_ENDS.get(key):
            solid = solid_of(d)
            for x in _DEAD_ENDS[key]:
                if solid and x[1] is None:
                    x[1] = solid_of(x[0])
                if solid and x[1] == solid:
                    if progress is not None:   # (as far as the search from it got: what the planes to skip go by)
                        progress[0] = max(progress[0], x[2])
                    return
        before = progress[0] if progress is not None else -1
        if progress is not None:
            progress[0] = -1
        yield from step_on(i, choices, picked, vol, planes)
        # (only a search that ran to its end says so)
        if not late():
            _DEAD_ENDS.setdefault(key, []).append([d, solid, progress[0] if progress is not None else -1])
        if progress is not None:
            progress[0] = max(before, progress[0])

    def step_on(i, choices, picked, vol, planes):
        def advance(c, p, v, next_planes=None):
            yield from step(i + 1, c, p, v, planes if next_planes is None else next_planes)

        if __import__("time").time() > _deadline[0] or _shut["hopeless"]:
            return
        if progress is not None:
            progress[0] = max(progress[0], feats.index(order[i]) if i < len(order) else len(feats))
            if progress[0] > _REFUSED["deepest"]:
                _REFUSED.update(deepest=progress[0], deep_at=__import__("time").time())
        if KEEP["on"]:
            at = feats.index(order[i]) if i < len(order) else len(feats)
            if at > KEEP["at"]:
                KEEP.update(at=at, best=(dict(choices), dict(picked), dict(planes or {}), constraints))
        if i == len(order):
            d = features.design(name, feats, choices, planes, constraints, picked)
            d.pop("pending", None)
            yield d
            return
        f = order[i]
        if (f.kind in ("boss", "cut") and not f.from_face and f.thin_mm is None and f.profile
                and "tangent_regions_tried:" + f.profile not in picked
                and sum(k.startswith("tangent_region:") for k in picked) < 2
                and f.selected_loops is None and not f.regions):
            from .tangent_regions import tangent_regions
            sk = next((g.sketch for g in feats if g.name == f.profile), None)
            if sk and tangent_regions(sk):
                base = dict(picked, **{"tangent_regions_tried:" + f.profile: True})
                for mode in ("outer", "annulus"):
                    yield from step(i, choices, dict(base, **{"tangent_region:" + f.profile: mode}), vol, planes)
                yield from step(i, choices, base, vol, planes)
                return
        if (f.kind in ("boss", "cut") and not f.from_face and f.thin_mm is None and f.profile
                and "line_regions_tried:" + f.profile not in picked
                and not any(k.startswith("line_region:") for k in picked)
                and sum(g.profile == f.profile for g in feats) == 1 and f.selected_loops is None and not f.regions):
            from .line_regions import line_regions
            sk = next((g.sketch for g in feats if g.name == f.profile), None)
            plan = line_regions(sk) if sk else None
            if plan:
                base = dict(picked, **{"line_regions_tried:" + f.profile: True})
                yield from step(i, choices, base, vol, planes)
                for n in range(len(plan[1])):
                    yield from step(i, choices, dict(base, **{"line_region:" + f.profile: n}), vol, planes)
                return
        # (regions with curves drawn again since, or that end at edges of the body so far, with those
        # drawn in the sketch)
        if f.edge_regions and f.profile and "edges:" + f.profile not in picked:
            from .edge_regions import ways
            from .fillets import _edge_answers
            sk, own = f.edge_regions
            edges = []
            if i > 0:
                d, _r = _prefix(name, feats, choices, planes, constraints, picked, order[i - 1].name, cli, tmp)
                edges = [e for r in _edge_answers(d, cli, tmp) or [] for e in r.get("edges", [])]
            for way in ways(sk, own, edges, sk.planes[min(planes.get(f.profile, 0), len(sk.planes) - 1)][:2]) if sk.planes else []:
                yield from step(i, choices, dict(picked, **{"edges:" + f.profile: way}), vol, planes)
        if (f.kind in ("revolve", "revcut") and f.profile and f.selected_loops is None
                and "line_regions_tried:" + f.profile not in picked
                and not any(k.startswith("line_region:") for k in picked)
                and sum(g.profile == f.profile for g in feats) == 1 and not f.regions):
            from .line_regions import line_regions
            sk = next((g.sketch for g in feats if g.name == f.profile), None)
            plan = line_regions(sk) if sk else None
            if plan:
                base = dict(picked, **{"line_regions_tried:" + f.profile: True})
                for n in range(len(plan[1])):
                    yield from step(i, choices, dict(base, **{"line_region:" + f.profile: n}), vol, planes)
                yield from step(i, choices, base, vol, planes)
                return
        if f.kind in ("revolve", "revcut") and f.profile and "revolve_profile:" + f.name not in picked:
            from .profile_candidates import revolve_closures
            sk = next((g.sketch for g in feats if g.name == f.profile), None)
            for line, axis, curves in revolve_closures(sk) if sk else []:
                p2 = dict(picked, **{"revolve_closure:" + f.profile: line,
                                    "revolve_profile:" + f.name: {"axis": axis, "loop": curves}})
                yield from step(i, choices, p2, vol, planes)
        if (f.kind in ("boss", "cut", "revolve", "revcut") and not getattr(f, "thin_mm", None)
                and f.profile and "profile_lines:" + f.profile not in picked
                and "line_region:" + f.profile not in picked and not getattr(f, "regions", None)
                and not any(g.profile == f.profile and g.selected_loops is not None for g in feats)):
            from .profile_candidates import recoverable_profile_lines
            sk = next((g.sketch for g in feats if g.name == f.profile), None)
            lines = recoverable_profile_lines(sk) if sk else []
            if lines:
                yield from step(i, choices, dict(picked, **{"profile_lines:" + f.profile: lines}), vol, planes)
        if f.kind in ("boss", "cut"):
            seen = []
            first = not any(x.kind in ("boss", "cut", "revolve", "revcut", "sweep", "loft", *sheet_ops) for x in order[:i]) and \
                not any(x.kind == "import" for x in feats[:feats.index(f)])
            ops = _extrude_ops(f, first)
            if getattr(f, "from_face", False):
                # its sketch has no curves of its own (model edges it selects): an extrude of a face
                # of the body so far, each flat one tried, both ways
                if first:
                    return
                from . import fillets as _fl
                d_pre = features.design(name, feats, choices, planes, constraints, picked, feats[feats.index(f) - 1].name)
                d_pre.pop("pending", None)
                faces = [x for x in (_body_faces(cli, d_pre, tmp)) if x.get("plane_normal")][:16]
                unchanged = None
                for x in faces:
                    for opt in ("positive", "negative"):
                        for op in ops:
                            c2 = dict(choices, **{f.name: (opt, op)})
                            p2 = dict(picked, **{"face:" + f.name: [list(x["point"]), list(x["plane_normal"])]})
                            _d, r = _prefix(name, feats, c2, planes, constraints, p2, f.name, cli, tmp)
                            if not ok(r, i, planes):
                                continue
                            if vol is not None and _extrude_unchanged(vol, r["volume"], f.kind, op):
                                if unchanged is None and _can_keep_unchanged_extrude(f.kind, op):
                                    unchanged = (c2, p2, r["volume"])
                                continue
                            if not reachable(r, i):
                                continue
                            key = geometry_key(r)
                            if key in seen:
                                continue
                            seen.append(key)
                            yield from advance(c2, p2, r["volume"])
                if not seen and unchanged is not None:
                    yield from advance(*unchanged)
                return
            # no depth in the file: through all, or up to a flat face of the body so far
            tos = [None]
            named_spans, named_pairs, anchor = [], [], None
            if (f.through_all or f.end_type in (4, 5)) and not first:
                from .endrefs import curved_face_points
                d0 = _design_before(i, order, name, feats, choices, planes, constraints, picked)
                faces = _body_faces(cli, d0, tmp)
                named_spans = _named_end_spans(f, feats, d0, faces, planes or {})
                named_pairs = _named_end_pairs(f, feats, d0, faces, planes or {})
                anchor = _anchored_end_pair(f, feats, d0, faces, planes or {})
                tos = _named_end_points(f, feats, d0, faces) + [None]
                for point in [tuple(x["point"]) for x in faces if x.get("plane_normal")][:16] + curved_face_points(f, faces):
                    if point not in tos:
                        tos.append(point)
            from .endrefs import next_spans, target_spans
            end_spans = named_spans + [s for s in target_spans(f, feats, planes or {}) if s not in named_spans]
            if f.end_type == 2 and not first:
                d0 = _design_before(i, order, name, feats, choices, planes, constraints, picked)
                end_spans = next_spans(f, feats, planes or {}, _body_faces(cli, d0, tmp))
                # the next face the outline meets isn't always the nearest level one (a groove
                # beside it): those where the part has edges along the outline first
                sk_f = next((x.sketch for x in feats if x.name == f.profile), None)
                if sk_f and sk_f.planes and ref_edges:
                    pl = sk_f.planes[min((planes or {}).get(f.profile, 0), len(sk_f.planes) - 1)]
                    end_spans = sorted(end_spans, key=lambda s: -int(0.5 + _outline_on_edges(
                        sk_f, pl, s[1] if s[0] == "positive" else -s[1], ref_edges)))
            if f.kind == "cut" and f.end_type in (2, 3, 4, 5) and not first:
                # the face it ends at can be round or slanted, or not be found: where nothing lies
                # beyond it, that is through all (span 0)
                end_spans = end_spans + [(o, 0.0) for o in ("positive", "negative", "symmetric")]
            # a boss through all reaches as far as the body does (SolidCraft's through all, made
            # for cuts, runs past it): the distance from its sketch plane to the body's box
            spans = {}
            if f.through_all and not first and f.kind == "boss":
                _d0, r0 = _prefix(name, feats, choices, planes, constraints, picked, order[i - 1].name, cli, tmp)
                sk_f = next((x for x in feats if x.name == f.profile), None)
                if r0 and r0.get("lo") and sk_f and sk_f.sketch.planes:
                    pl = sk_f.sketch.planes[min((planes or {}).get(sk_f.name, 0), len(sk_f.sketch.planes) - 1)]
                    (_x, _y, n), t = pl[0], pl[1]
                    o = [c * 1000 for c in t]
                    corners = [(a, b, c) for a in (r0["lo"][0], r0["hi"][0]) for b in (r0["lo"][1], r0["hi"][1])
                               for c in (r0["lo"][2], r0["hi"][2])]
                    reach = [sum((p - q) * m for p, q, m in zip(cn, o, n)) for cn in corners]
                    up, down = max(reach), -min(reach)
                    spans = {"positive": up, "negative": down, "symmetric": 2 * max(up, down)}
            if not spans:
                spans = _both_ways_spans(f) or {}
            # a sketch whose plane reads through the origin may be on a face of the body so far
            # whose plane wasn't stored: it is tried from each side of the body's box along its normal
            starts = []
            if not first and not f.through_all and f.depth_mm:
                sk_f = next((x for x in feats if x.name == f.profile), None)
                pl = sk_f.sketch.planes[min((planes or {}).get(sk_f.name, 0), len(sk_f.sketch.planes) - 1)] \
                    if sk_f and sk_f.sketch.planes else None
                if pl and all(abs(c) < 1e-12 for c in pl[1]):
                    d_pre, r0 = _prefix(name, feats, choices, planes, constraints, picked, order[i - 1].name, cli, tmp)
                    if r0 and r0.get("lo"):
                        n = pl[0][2]
                        corners = [(a, b, c) for a in (r0["lo"][0], r0["hi"][0]) for b in (r0["lo"][1], r0["hi"][1])
                                   for c in (r0["lo"][2], r0["hi"][2])]
                        along = [sum(p * m for p, m in zip(cn, n)) for cn in corners]
                        # the sides of the body's box, then its flat faces parallel to the sketch (a
                        # pocket's floor), at most 8
                        cands = [max(along), min(along)]
                        from . import fillets as _fl
                        for x in (_body_faces(cli, d_pre, tmp)) if d_pre else []:
                            pn = x.get("plane_normal")
                            if pn and abs(sum(p * m for p, m in zip(pn, n))) > 1 - 1e-9:
                                cands.append(sum(p * m for p, m in zip(x["point"], n)))
                        for v in cands:
                            if abs(v) > 1e-6 and all(abs(v - w) > 1e-6 for w in starts) and len(starts) < 8:
                                starts.append(v)
            # a boss can't reach past the part: loops of its sketch that do (a stray circle read
            # with the outline) are also tried left out, all together
            drops = [None]
            if f.kind == "boss" and not getattr(f, "thin_mm", None) and not f.regions:
                sk_f = next((x for x in feats if x.name == f.profile), None)
                if sk_f and sk_f.sketch.planes:
                    pl = sk_f.sketch.planes[min((planes or {}).get(sk_f.name, 0), len(sk_f.sketch.planes) - 1)]
                    out_ids = outside_loops(sk_f.sketch, pl, ref)
                    if out_ids and any(not set(ids) & set(out_ids) for ids, _p in features._loops(sk_f.sketch)):
                        drops.append(out_ids)
            # Saved contour selections take precedence, including on shared sketches.
            if (f.kind in ("boss", "cut") and not getattr(f, "thin_mm", None) and f.profile and not f.regions
                    and not any(g.profile == f.profile and g.selected_loops is not None for g in feats)):
                sk_f = next((x for x in feats if x.name == f.profile), None)
                if sk_f and sk_f.sketch:
                    from .profile_candidates import nested_loop_drops, supported_circle_drop
                    for ids in _nested_circle_drops(sk_f.sketch) + nested_loop_drops(sk_f.sketch):
                        if ids not in drops:
                            drops.append(ids)
                    if sk_f.sketch.planes and ref_edges:
                        k = min((planes or {}).get(sk_f.name, 0), len(sk_f.sketch.planes) - 1)
                        frame, origin, _source = sk_f.sketch.planes[k]
                        preferred = supported_circle_drop(sk_f.sketch, (frame, origin), ref_edges)
                        if preferred is not None:
                            drops = [preferred] + [d for d in drops if d != preferred]
                    # (a circle stored twice that made no face: without it first)
                    twice = [f"c{n + 1}" for n in sorted(sk_f.sketch.twice_circles)]
                    if twice:
                        drops = [twice] + [d for d in drops if d != twice]
            sides = ["center", "inside", "outside"] if getattr(f, "thin_mm", None) else [None]
            from .sketchread import _outer_line_loops, unsettled_arcs
            sk_f = next((x for x in feats if x.name == f.profile), None)
            outlines = [True, False] if sk_f and sk_f.sketch and not f.regions and _outer_line_loops(sk_f.sketch) is not None else [False]
            # a cut may keep its profile and take the rest (SolidWorks' flip side to cut): tried last
            flips = [False, True] if f.kind == "cut" and not first and not getattr(f, "thin_mm", None) else [False]
            directions = ("positive", "negative", "symmetric")
            if first and sk_f and sk_f.sketch and sk_f.sketch.planes:
                pl = sk_f.sketch.planes[min((planes or {}).get(sk_f.name, 0), len(sk_f.sketch.planes) - 1)]
                directions = _first_extrude_directions(feats, sk_f.name, (pl[0], pl[1]))
            directions = _extrude_order(f, directions)
            from .extrudeends import order_ways, recorded_start
            normal = own_start = None
            if sk_f and sk_f.sketch and sk_f.sketch.planes:
                pl = sk_f.sketch.planes[min((planes or {}).get(sk_f.name, 0), len(sk_f.sketch.planes) - 1)]
                normal, own_start = pl[0][2], recorded_start(f, pl)
            if own_start is not None:
                starts = [own_start] + [v for v in starts if abs(v - own_start) > 1e-6]
            unchanged = None
            cuts_nothing = None
            mirrored = []
            center_later = []
            defer_by_center = True
            prefer_pair = False
            if anchor and not f.mid_plane and not f.through_all:
                plain, pair = anchor
                named_spans = [plain] + [v for v in named_spans if v != plain]
                named_pairs = [pair] + [v for v in named_pairs if v != pair]

                def probe_span(direction, span, start=None):
                    c = dict(choices, **{f.name: (direction, ops[0])})
                    p = dict(picked, **{"span:" + f.name: span})
                    if start is not None:
                        p["start:" + f.name] = start
                    if sides[0]:
                        p["thin:" + f.name] = sides[0]
                    return _prefix(name, feats, c, planes, constraints, p, f.name, cli, tmp)[1]

                a = probe_span(*plain)
                b = probe_span(*pair)
                prefer_pair = _prefer_paired_prefix(a, b)
            attempts = ((o, p, t, off, sd, s_, s2, d2, fs, outer) for fs in flips for sd in sides for t in tos
                                                  for off in ([None, f.depth_mm, -f.depth_mm] if t is not None and f.end_type == 5 and f.depth_mm else [None]) for p in ops
                                                  for o, s_, s2 in order_ways(f, p, [
                                                      (o, s_, s2) for o in (("symmetric",) if f.mid_plane else directions)
                                                      for s_ in _extrude_spans(f, o, end_spans, spans) if t is None or s_ != 0
                                                      for s2 in [None] + starts], normal, own_start)
                                                  for d2 in drops for outer in outlines)
            # walls with a draft lean in or, tried second, out
            leans = [False, True] if f.draft_deg_sides else [False]
            for (opt, op, to, off, side, sp, st, dr, fl, outer), lean in ((a, w) for a in _extrude_attempts(
                    f, named_spans, named_pairs, ops, sides, drops, outlines, attempts, prefer_pair) for w in leans):
                c2 = dict(choices, **{f.name: (opt, op)})
                p_to = dict(picked, **{"to:" + f.name: to}) if to is not None else picked
                if off is not None:
                    p_to = dict(p_to, **{"tooffset:" + f.name: off})
                if sp is not None:
                    p_to = dict(p_to, **{"span:" + f.name: sp})
                if st is not None:
                    p_to = dict(p_to, **{"start:" + f.name: st})
                if dr is not None:
                    p_to = dict(p_to, **{"drop:" + f.name: dr})
                if outer:
                    p_to = dict(p_to, **{"outer:" + f.name: True})
                if side:
                    p_to = dict(p_to, **{"thin:" + f.name: side})
                if fl:
                    p_to = dict(p_to, **{"flipside:" + f.name: True})
                if lean:
                    p_to = dict(p_to, **{"draftout:" + f.name: True})
                if f.name in _shut["by_curves"]:
                    p_to = dict(p_to, **{"curves:" + f.name: True})
                # (a profile that doesn't close fails every way: once is enough, and what is left of
                # its other side is no profile either)
                drawn = _profile_key(f, c2, p_to)
                if drawn in _shut["unclosed"]:
                    continue
                _d, r = _prefix(name, feats, c2, planes, constraints, p_to, f.name, cli, tmp)
                if _sides_unknown(f, r) and f.name not in _shut["by_curves"]:
                    _shut["by_curves"].add(f.name)
                    p_to = dict(p_to, **{"curves:" + f.name: True})
                    _d, r = _prefix(name, feats, c2, planes, constraints, p_to, f.name, cli, tmp)
                if _never_closes(f, r):
                    _shut["unclosed"].add(drawn)
                    continue
                _shut["closed"].add(f.name)
                if not ok(r, i, planes):
                    continue
                if vol is not None and _extrude_unchanged(vol, r["volume"], f.kind, op):
                    if unchanged is None and not fl and _can_keep_unchanged_extrude(f.kind, op):
                        unchanged = (c2, p_to, r["volume"])
                    if cuts_nothing is None and not fl and _may_cut_nothing(f, op):
                        cuts_nothing = (c2, p_to, r["volume"])
                    continue
                if not reachable(r, i):
                    continue
                key = geometry_key(r)
                if key in seen:
                    continue
                # Try a reflected placement after candidates with distinct bounds or volume.
                if any(k.same_but_mass(key) for k in seen):
                    mirrored.append((c2, p_to, r["volume"], key))
                    continue
                seen.append(key)
                if defer_by_center and _prefix_center_matches(f, r) is False:
                    if len(center_later) < 8:
                        center_later.append((c2, p_to, r["volume"]))
                        continue
                    # Resume the original order if the recorded center has not
                    # identified a candidate within the bounded delay.
                    defer_by_center = False
                    for c3, p3, v in center_later:
                        if past_deadline():
                            return
                        yield from advance(c3, p3, v)
                    center_later.clear()
                yield from advance(c2, p_to, r["volume"])
            for c2, p_to, v in center_later:
                if past_deadline():
                    return
                yield from advance(c2, p_to, v)
            for c2, p_to, v, key in mirrored:
                if __import__("time").time() > _deadline[0]:
                    return
                if key not in seen:
                    seen.append(key)
                    yield from advance(c2, p_to, v)
            # no way of it changes the solid (a boss inside one before it, from the same sketch): it
            # adds nothing, and the rest goes on from the solid as it was
            if not seen and unchanged is not None:
                yield from advance(*unchanged)
            # (no way its profile is drawn closes, on any frame and after any other choice)
            if (not seen and f.name not in _shut["closed"] and any(k[0] == f.name for k in _shut["unclosed"])
                    and "line_regions_tried:" + f.profile not in picked and "profile_lines:" + f.profile not in picked
                    and not any(k.startswith(("arcs:", "sweeps:")) and k.endswith(":" + f.profile) for k in choices)
                    and sk_f and not sk_f.sketch.alt_centres and not unsettled_arcs(sk_f.sketch)):
                _shut["hopeless"] = f.name
                stop(f.name, f"{f.profile} never closes")
                return
            if not seen and unchanged is None:
                # Retry the failing feature's recorded frames before varying
                # unrelated sketches in the outer plane search.
                retry = "plane_retry:" + f.name
                if retry not in picked:
                    for k in _profile_plane_alternatives(feats, f, planes):
                        if past_deadline():
                            return
                        p2 = dict(picked, **{retry: True})
                        pl2 = dict(planes or {}, **{f.profile: k})
                        yield from step(i, choices, p2, vol, pl2)
            if cuts_nothing is not None and not past_deadline():
                yield from advance(*cuts_nothing)
            if not seen and unchanged is None:
                stop(f.name, "every direction or operation of the extrude failed, or was pruned")
            return
        if f.kind in sheet_ops:
            import itertools
            from . import sheetsearch

            at = next(k for k, g in enumerate(feats) if g is f)
            before = feats[:at]
            rule = next((g for g in feats if g.kind == "sheetrule"), None)
            if rule and not any(g is rule for g in before):
                before = [*before, rule]
            prefix = features.design(name, before, choices, planes, constraints, picked)
            if prefix.pop("pending", None):
                return

            def evaluate_sheet(delta):
                if delta is None:
                    return _evaluate_design(cli, prefix, tmp)
                p = dict(picked, **delta)
                return _prefix(name, feats, choices, planes, constraints, p, f.name, cli, tmp)[1]

            proposals = sheetsearch.candidates(f, feats, prefix, planes, cli, tmp, evaluate_sheet, ref, picked.get(""))
            limit = 128 if f.kind == "sheetedge" else 64 if f.kind in ("sheetfold", "sheetbase") else 40
            seen, tries = [], []
            for delta, plane_delta in itertools.islice(proposals, limit):
                if past_deadline():
                    return
                p2 = dict(picked, **delta)
                pl2 = dict(planes or {}, **plane_delta)
                _d, r = _prefix(name, feats, choices, pl2, constraints, p2, f.name, cli, tmp)
                if not ok(r, i, pl2) or not reachable(r, i):
                    continue
                key = geometry_key(r)
                if key in seen:
                    continue
                seen.append(key)
                # Prefer candidates whose box shares more sides with the reference. The
                # remaining candidates stay available for later features and final verification.
                sides = 0
                if ref and ref.get("lo") and r.get("lo"):
                    tol = REL * max(1.0, max(h - l for l, h in zip(ref["lo"], ref["hi"])))
                    sides = sum(abs(a - b) <= tol for side in ("lo", "hi") for a, b in zip(r[side], ref[side]))
                tries.append((sides, p2, pl2, r["volume"]))
                if f.kind not in ("sheetbase", "sheetfold", "sheetedge", "sheetconvert"):
                    yield from advance(choices, p2, r["volume"], pl2)
            if f.kind in ("sheetbase", "sheetfold", "sheetedge", "sheetconvert"):
                for _sides, p2, pl2, volume in sorted(tries, key=lambda x: -x[0]):
                    yield from advance(choices, p2, volume, pl2)
            return
        if f.kind in ("revolve", "revcut"):
            # the sketch, axis and angle come from the feature and its sketch; the outer search
            # chooses between the axes the sketch records and the two directions
            _d, r = _prefix(name, feats, choices, planes, constraints, picked, f.name, cli, tmp)
            if not ok(r, i, planes) or not reachable(r, i):
                return
            yield from advance(choices, picked, r["volume"])
            return
        if f.kind == "shell":
            # open at each flat face of the body so far (those fitting the face SolidWorks names first)
            from . import fillets as _fl
            d0 = features.design(name, feats, choices, planes, constraints, picked)
            d0.pop("pending", None)
            by_name = {g["name"]: g["id"] for g in d0["features"]}
            want = None
            if f.mirror_face:
                src = next((x.name for x in feats if x.fid == f.mirror_face[1]), None)
                want = (f.mirror_face[0], by_name.get(src))
            from .shell_cylinder import shell_cylinder
            from .design import param_name
            if shell_cylinder(feats, d0["features"], f, 1, param_name):
                p2 = dict(picked, **{"shell_cylinder:" + f.name: True})
                _d, res = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if ok(res, i, planes) and reachable(res, i):
                    yield from advance(choices, p2, res["volume"])
            faces = [x for x in (_body_faces(cli, d0, tmp)) if x.get("plane_normal")]
            fits = lambda x: bool(want and (lambda fc: fc and fc[0][0] == want[0] and fc[0][1] == want[1])(  # noqa: E731
                _fl._faces(x["name"] + "|" + x["name"]) if x.get("name") else None))
            seen = []
            for face in sorted(faces, key=lambda x: not fits(x))[:16]:
                p2 = dict(picked, **{"shell:" + f.name: [face["point"]]})
                _d, res = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if not ok(res, i, planes) or not reachable(res, i):
                    continue
                key = geometry_key(res)
                if key in seen:
                    continue
                seen.append(key)
                yield from advance(choices, p2, res["volume"])
            return
        if f.kind in ("draft", "moveface"):
            # The selected faces of the independently rebuilt prefix.
            d0, r0 = _prefix(name, feats, choices, planes, constraints, picked, f.name, cli, tmp)
            seen = []
            if f.kind == "draft" and f.draft_record:
                # The record gives the whole draft. Its faces are only looked
                # up when the recorded point is not on the body.
                from .drafts import recorded_faces

                def recorded():
                    yield f.draft_record[:3]
                    if not seen:
                        yield from recorded_faces(f, feats, d0, _body_faces(cli, d0, tmp) or [])
                opts = recorded()
            elif f.kind == "draft":
                from .drafts import planar_candidates
                opts = planar_candidates(f, feats, d0, _body_faces(cli, d0, tmp) or [])
            else:
                from .drafts import move_candidates
                opts = move_candidates(f, feats, d0, _body_faces(cli, d0, tmp) or [])
            for opt in opts:
                p2 = dict(picked, **{f.kind + ":" + f.name: opt})
                _d, res = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if not ok(res, i, planes) or not reachable(res, i):
                    continue
                if r0 and r0.get("volume") and abs(res["volume"] - r0["volume"]) <= SAME * max(1.0, r0["volume"]):
                    continue   # it changed nothing: not those faces
                key = geometry_key(res)
                if key in seen:
                    continue
                seen.append(key)
                yield from advance(choices, p2, res["volume"])
            return
        if f.kind in ("loft", "loftcut"):
            # ruled from section to section where the guides run so, following the guides as
            # rails, then without them
            for way in ("ruled", "rails", "plain"):
                if (way != "plain" and not f.guides) or (way == "ruled" and len(f.sections) < 3):
                    continue
                p2 = dict(picked, **{"loft:" + f.name: way})
                _d, res = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if ok(res, i, planes) and reachable(res, i):
                    yield from advance(choices, p2, res["volume"])
            return
        if f.kind in ("sweep", "sweepcut"):
            if f.helix:
                # The circle supplies the axis, while the sweep sketch supplies the section.
                # Both senses of axial travel and rotation remain subject to the full shape gate.
                for sign, clockwise in ((-1, False), (-1, True), (1, False), (1, True)):
                    if past_deadline():
                        return
                    p2 = dict(picked, **{"helix:" + f.name: (sign, clockwise)})
                    _d, res = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                    if ok(res, i, planes) and reachable(res, i):
                        yield from advance(choices, p2, res["volume"])
                return
            seen = []
            for swap in (False, True):
                p2 = dict(picked, **{"swap:" + f.name: swap})
                _d, res = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if not ok(res, i, planes) or not reachable(res, i):
                    continue
                key = geometry_key(res)
                if key in seen:
                    continue
                seen.append(key)
                yield from advance(choices, p2, res["volume"])
            return
        if f.kind == "scale":
            # about the origin, the centre of mass or the middle of the box of the solid so far
            _d0, r0 = _prefix(name, feats, choices, planes, constraints, picked, order[i - 1].name, cli, tmp) if i else (None, None)
            origins = [[0.0, 0.0, 0.0]]
            if r0 and r0.get("com"):
                origins.append(list(r0["com"]))
            if r0 and r0.get("lo"):
                origins.append([(a + c) / 2 for a, c in zip(r0["lo"], r0["hi"])])
            seen = []
            for o in origins:
                p2 = dict(picked, **{"scale:" + f.name: o})
                _d, res = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if not ok(res, i, planes) or not reachable(res, i):
                    continue
                key = geometry_key(res)
                if key in seen:
                    continue
                seen.append(key)
                yield from advance(choices, p2, res["volume"])
            return
        if f.kind == "rib":
            # which way the wall fills, and whether the ends run on to the body; which side of its
            # sketch it lies on only where its record doesn't say, or doesn't fit the plane tried
            seen, built = [], False
            for side in (None, 0, 1, -1):
                if (side is None and not f.rib) or (side is not None and f.rib and built):
                    continue
                # (a drafted wall may lean either way: its record doesn't say)
                for extend, flip, lean in ((e, fl, n) for n in ((False, True) if f.draft_deg else (False,))
                                           for e, fl in ((True, False), (True, True), (False, False), (False, True))):
                    p2 = dict(picked, **{"rib:" + f.name: (flip, extend, side, lean)})
                    d, res = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                    if not any(g["name"] == f.name for g in d["features"]):
                        break
                    built = True
                    if not ok(res, i, planes) or not reachable(res, i):
                        continue
                    if vol is not None and res["volume"] <= vol * (1 + 1e-9):
                        continue         # a rib that adds nothing isn't one
                    key = geometry_key(res)
                    if key in seen:
                        continue
                    seen.append(key)
                    yield from advance(choices, p2, res["volume"])
            return
        if f.kind == "dome":
            # on a flat face that is a whole disc (its area that of the circle through its edge)
            from . import fillets as _fl
            d0 = features.design(name, feats, choices, planes, constraints, picked)
            d0.pop("pending", None)
            seen = []
            for face in _body_faces(cli, d0, tmp):
                n = face.get("plane_normal")
                if not n:
                    continue
                c, pt = face["centroid"], face["point"]
                r = (face["area"] / 3.141592653589793) ** 0.5
                if not (0.98 * r <= max(sum((p - q) ** 2 for p, q in zip(pt, c)) ** 0.5, 1e-9) <= 1.02 * r) and r > 0:
                    pass   # (the pick point need not be on the rim: the area decides)
                for sgn in (1, -1):
                    nn = [sgn * x for x in n]
                    p2 = dict(picked, **{"dome:" + f.name: (c, nn, r)})
                    _d, res = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                    if not ok(res, i, planes) or not reachable(res, i):
                        continue
                    key = geometry_key(res)
                    if key in seen:
                        continue
                    seen.append(key)
                    yield from advance(choices, p2, res["volume"])
            return
        if f.kind == "pattern":
            from . import fillets as _fl
            whats = _pattern_targets(f, order[:i])
            pt = f.pattern
            pats = []
            if pt["kind"] == "linear":
                axes = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)]
                if f.path:
                    path = next((x.sketch for x in feats if x.name == f.path), None)
                    axes = features.straight_pattern_directions(path, planes.get(f.path, 0)) if path else []
                # A recorded source sketch can supply a rotated frame. Keep the
                # existing world directions first and try only its two axes.
                frame = _source_pattern_axes(f, feats, order[:i], planes)
                directions = [(a, axes) for a in axes]
                directions += [(a, frame) for a in frame if not any(_same_pattern_axis(a, b) for b in axes)]
                for a, partners in directions:
                    p = {"type": "rectangular", "dir1": list(a), "count1": repr(int(pt["count1"])), "spacing1": repr(pt["spacing1"])}
                    if pt.get("count2") and pt.get("spacing2"):
                        for a2 in partners:
                            if abs(sum(x * y for x, y in zip(a, a2))) < 1e-9:
                                pats.append(dict(p, dir2=list(a2), count2=repr(int(pt["count2"])), spacing2=repr(pt["spacing2"])))
                    else:
                        pats.append(p)
                if pt.get("count2") and pt.get("spacing2"):
                    # Include a rotated grid when its first axis was already a
                    # world candidate but its second axis was not.
                    for a in frame:
                        if not any(_same_pattern_axis(a, b) for b in axes):
                            continue
                        for a2 in frame:
                            if (not any(_same_pattern_axis(a2, b) for b in axes)
                                    and abs(sum(x*y for x, y in zip(a, a2))) < 1e-9):
                                pats.append({"type": "rectangular", "dir1": list(a), "count1": repr(int(pt["count1"])),
                                             "spacing1": repr(pt["spacing1"]), "dir2": list(a2),
                                             "count2": repr(int(pt["count2"])), "spacing2": repr(pt["spacing2"])})
            else:
                d0 = features.design(name, feats, choices, planes, constraints, picked)
                d0.pop("pending", None)
                lines = [(c["cylinder"]["origin"], c["cylinder"]["axis"]) for c in (_body_faces(cli, d0, tmp)) if c.get("cylinder")]
                lines += [((0, 0, 0), (1, 0, 0)), ((0, 0, 0), (0, 1, 0)), ((0, 0, 0), (0, 0, 1))]
                n = int(pt["count1"])
                totals = [pt["angle"]] + ([pt["angle"] * (n - 1)] if pt["angle"] * (n - 1) <= 360 and n > 1 and pt["angle"] < 360 else [])
                for o, a in lines:
                    for tot in totals:
                        pc = {"type": "circular", "origin": [round(c, 9) for c in o], "axis": [round(c, 12) for c in a],
                              "count": repr(n), "angle": f"{tot:g} deg"}
                        if pc not in pats:
                            pats.append(pc)
            pats = _pattern_variants(pats, pt)
            seen = []
            # as its record places it, before the ways that are only tried
            recorded = _recorded_patterns(pt)
            for what in whats if recorded else []:
                placed = []
                for p in recorded:
                    p2 = dict(picked, **{"pattern:" + f.name: (p, what)})
                    _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                    if not ok(r, i, planes) or not reachable(r, i):
                        continue
                    key = geometry_key(r, copies=True)
                    if key in seen:
                        continue
                    seen.append(key)
                    placed.append((_d, p2, r["volume"]))
                # the way whose copies have the most edges the part itself has, first
                if len(placed) > 1 and ref_edges:
                    placed.sort(key=lambda w: -edges_in_common(_design_edges(cli, w[0], tmp), ref_edges))
                for _d, p2, v in placed:
                    yield from advance(choices, p2, v)
            # every way first, then the ways that change the solid most: a direction that puts
            # copies off the part changes it less (FTC 09's LPattern1: 2 of its 4 holes)
            ways = []
            for what in whats:
                for p in pats[:40]:
                    p2 = dict(picked, **{"pattern:" + f.name: (p, what)})
                    _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                    if not ok(r, i, planes) or not reachable(r, i):
                        continue
                    key = geometry_key(r, copies=True)
                    if key in seen:
                        continue
                    seen.append(key)
                    ways.append((abs(r["volume"] - vol) if vol is not None and r["volume"] is not None else 0.0, p2, r["volume"]))
            for _change, p2, v in sorted(ways, key=lambda w: -w[0]):
                yield from advance(choices, p2, v)
            return
        if f.kind == "thread":
            from . import thread_profiles
            form = thread_profiles.profile(feats, f)
            if form:
                # The source profile fixes the start around the bore and the
                # amount it extends below the floor. Test both hands separately.
                origin, inward = form['origin'], form['inward']
                face = [a + b * 0.1 for a, b in zip(origin, inward)]
                start = [a + b * 0.001 for a, b in zip(origin, inward)]
                for hand in ('right', 'left'):
                    p2 = dict(picked, **{"thread:" + f.name: (face, start, hand)})
                    _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                    if ok(r, i, planes) and reachable(r, i):
                        yield from advance(choices, p2, r["volume"])
            # on a cylinder of the body so far about its size (the major diameter outside, about
            # the tap drill inside), from either end
            from . import fillets as _fl
            d0 = features.design(name, feats, choices, planes, constraints, picked)
            d0.pop("pending", None)
            r_major = f.thread["diameter"] / 2
            seen = []
            for face in _body_faces(cli, d0, tmp):
                cyl = face.get("cylinder")
                if not cyl or not (0.7 * r_major <= cyl["radius"] <= 1.05 * r_major):
                    continue
                ax, c, pt = cyl["axis"], face["centroid"], face["point"]
                h = face["area"] / (2 * 3.141592653589793 * cyl["radius"])
                along = sum((p - q) * a for p, q, a in zip(pt, c, ax))
                rim = [p - along * a for p, a in zip(pt, ax)]          # the point, moved to mid-height
                for sgn in (1, -1):
                    start = [p + sgn * (h / 2 - 1e-3) * a for p, a in zip(rim, ax)]
                    p2 = dict(picked, **{"thread:" + f.name: (pt, start)})
                    _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                    if not ok(r, i, planes) or not reachable(r, i):
                        continue
                    key = geometry_key(r)
                    if key in seen:
                        continue
                    seen.append(key)
                    yield from advance(choices, p2, r["volume"])
            return
        if f.kind == "mirror":
            # the body so far mirrored about each plane it may be, and joined
            seen = []
            # what it mirrors: the cuts since the last boss, every feature after the first, the
            # feature before it, or the whole body (SolidWorks' list of features isn't read yet)
            whats = _mirror_targets(f, order[:i])
            mirror_choices = [(pl, w) for w in whats
                              for pl in _mirror_planes(f, feats, choices, planes, constraints, picked, name, cli, tmp)]
            for plane, what in mirror_choices:
                p2 = dict(picked, **{"mirror:" + f.name: (plane, what)})
                _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if not ok(r, i, planes) or not reachable(r, i):
                    continue
                key = geometry_key(r, copies=True)
                if key in seen:
                    continue
                seen.append(key)
                yield from advance(choices, p2, r["volume"])
            return
        if f.kind == "split":
            # each tool it may be (the planes its record names, else each straight line of its
            # sketch), keeping both pieces, the first or the second
            tools = []
            for (x, y, _n), t in f.mirror_planes:
                pl = {"origin": [round(c * 1000, 9) for c in t], "x_dir": [round(c, 12) for c in x], "y_dir": [round(c, 12) for c in y]}
                if {"plane": pl} not in tools:
                    tools.append({"plane": pl})
            if f.mirror_face:
                tools += _split_face_tools(
                    f, feats, choices, planes, constraints, picked, name, cli, tmp)
            if f.profile:
                sk = next(x.sketch for x in feats if x.name == f.profile)
                if f.split_chain:
                    chain = features.split_curve_chain(sk)
                    if chain:
                        tools.append({"line": chain[0], "curves": chain[1:]})
                else:
                    tools += [{"line": curve} for curve in features.split_curve_ids(sk)]
            seen = []
            for tool in tools:
                for keep in (None, 0, 1):
                    p2 = dict(picked, **{"split:" + f.name: (tool, keep)})
                    _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                    if not ok(r, i, planes) or not reachable(r, i):
                        continue
                    key = geometry_key(r)
                    if key in seen:
                        continue
                    seen.append(key)
                    yield from advance(choices, p2, r["volume"])
            return
        if f.kind == "surfcut":
            # the splits are deterministic (one per sheet); the pieces all stay for the delete
            _d, r = _prefix(name, feats, choices, planes, constraints, picked, f.name, cli, tmp)
            if not ok(r, i, planes) or not reachable(r, i):
                return
            yield from advance(choices, picked, r["volume"])
            return
        if f.kind == "combine":
            # as many bodies as there are so far: all of them joined, or the others cut from one
            _d, r0 = _prefix(name, feats, choices, planes, constraints, picked, f.name, cli, tmp)
            names = list((r0 or {}).get("bodies") or [])
            if len(names) < 2 or len(names) != len(f.combine_bodies):
                return
            seen = []
            for op in [o for o in ("join", "cut") if f.combine in (None, o)]:
                for target in names[:1] if op == "join" else names:
                    got = {"target": target, "tools": [n for n in names if n != target], "op": op}
                    p2 = dict(picked, **{"combine:" + f.name: got})
                    _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                    if not ok(r, i, planes) or not reachable(r, i):
                        continue
                    key = geometry_key(r)
                    if key in seen:
                        continue
                    seen.append(key)
                    yield from advance(choices, p2, r["volume"])
            return
        if f.kind == "deletebody":
            # which body or bodies it removed: the split-off pieces (one cut can leave several),
            # any one body, or the cutting sheets
            _d, r0 = _prefix(name, feats, choices, planes, constraints, picked, f.name, cli, tmp)
            names = list((r0 or {}).get("bodies") or [])
            cands = [[n] for n in names]
            offcuts = [n for n in names if "(1)" in n]
            if len(offcuts) > 1:
                cands.insert(0, offcuts)
            seen = []
            for gone in cands:
                p2 = dict(picked, **{"deletebody:" + f.name: gone})
                _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if not ok(r, i, planes) or not reachable(r, i):
                    continue
                key = geometry_key(r)
                if key in seen:
                    continue
                seen.append(key)
                yield from advance(choices, p2, r["volume"])
            return
        if f.kind == "hole":
            # blind (its depth) or through all, drilled one way or the other: the ways that cut
            seen = []
            if f.points3d:
                # 3D-placed: each point's axis is the solid's own (no point sets to choose)
                sets = [None]
            else:
                # which of its placement sketch's points it drills at: by their flag (the user's
                # points against those SolidWorks added), points at the same place once
                sk = next(x.sketch for x in feats if x.name == f.profile)
                sets = _hole_point_sets(sk)
            for opt in [(a, c, s) for s in sets for a, c in ((False, False), (False, True), (True, False), (True, True))]:
                if opt[0] and "depth" not in f.hole and seen:
                    break
                p2 = dict(picked, **{"hole:" + f.name: opt[:2], "holepts:" + f.name: opt[2]})
                _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if not ok(r, i, planes) or (vol is not None and r["volume"] >= vol - SAME * max(1.0, vol)):
                    continue
                key = geometry_key(r)
                if key in seen:
                    continue
                seen.append(key)
                yield from advance(choices, p2, r["volume"])
            return
        # Adjacent rounds can consume the entire neck between a shoulder
        # and an axial arc. Try the source radii in the revolve sketch.
        if (f.kind == "fillet" and i + 1 < len(order) and order[i + 1].kind == "fillet"
                and "round_revolve:" + f.name not in picked
                and not any(k.startswith("round_revolve:") for k in picked)):
            from .round_profiles import revolve_plan
            second = order[i + 1]
            for rev in (x for x in order[:i] if x.kind in ("revolve", "revcut") and x.profile):
                sk = next((x.sketch for x in feats if x.name == rev.profile), None)
                if sk and revolve_plan(rev, sk, f, second, {"type": "sketch_axis", "axis": "y"}):
                    p2 = dict(picked, **{"round_revolve:" + f.name: second.name})
                    _d, r = _prefix(name, feats, choices, planes, constraints, p2, second.name, cli, tmp)
                    if ok(r, i + 1, planes) and reachable(r, i + 1):
                        yield from step(i + 2, choices, p2, r["volume"], planes)
        d = features.design(name, feats, choices, planes, constraints, picked)
        if d.pop("pending", None) != f.name:
            return
        if (f.kind == 'fillet' and not f.full_round and i > 0 and i + 1 == len(order)
                and order[i-1].kind == 'boss' and order[i-1].depth_mm and f.radius_mm
                and 0 < order[i-1].depth_mm < f.radius_mm):
            p2 = dict(picked, **{'round_boss:' + f.name: True})
            candidate = features.design(name, feats, choices, planes, constraints, p2)
            if not candidate.get('pending'):
                _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if ok(r, i, planes) and reachable(r, i):
                    yield from advance(choices, p2, r['volume'])
        flips = [False, True] if f.kind == "chamfer" and (f.chamfer_mm2 is not None or abs(f.chamfer_deg - 45) > 1e-6) else [False]
        found = fillets.rounded_first(fillets.candidates(d, f, feats, cli, tmp, picked.get(""), ref_edges), ref_edges)
        if f.kind == "chamfer" and any(g.kind == "chamfer" and (g.own_faces or g.own_cones) for g in feats):
            found = _by_own_faces(cli, d, tmp, f, feats, found)
        if f.name in rounds_gone:
            # SolidCraft can't build it: kept suppressed, on the edges that fit best
            found = [x for x in found if x[0]]
            once = [{n: m for m, n in edges} for edges, _amaps in found[:fillets.choice_limit(f)]]
            _REFUSED["sets"][f.name] = [([list(m) for m in o.values()], list(o)) for o in once]
            for edges, amaps in found[:1]:
                yield from advance(choices, dict(picked, **{f.name: edges, "": amaps, "leave:" + f.name: True}), vol)
            return
        for edges, amaps in found[:fillets.choice_limit(f)]:
            half = fillets.full_round_radius(d, edges, cli, tmp) if f.full_round else None
            if f.full_round and half is None:
                continue
            ways = flips
            if f.kind == "chamfer" and f.own_faces and len(flips) > 1:
                ways = _ways_on_own_faces(cli, tmp, f, flips, lambda flip: _prefix(
                    name, feats, choices, planes, constraints, dict(picked, **{f.name: edges, "": amaps, "flip:" + f.name: flip}),
                    f.name, cli, tmp))
            for flip in ways:
                p2 = dict(picked, **{f.name: edges, "": amaps, "flip:" + f.name: flip})
                if f.full_round:
                    p2["round:" + f.name] = half
                _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                if f.kind == "fillet" and not f.full_round and r and _left_out.as_wide_as_a_face(r["errors"]):
                    # exactly as wide as a round or bore beside its edge: a hair smaller
                    p3 = dict(p2, **{"ease:" + f.name: True})
                    _d, r3 = _prefix(name, feats, choices, planes, constraints, p3, f.name, cli, tmp)
                    if r3 and not r3["errors"]:
                        p2, r = p3, r3
                if f.kind == "fillet" and not f.full_round and r and len(edges) > 1:
                    # one picked edge SolidCraft says the round takes the whole of: the others
                    # without it (the shape check then says whether SolidWorks rounded it)
                    at = next((a for a in map(_left_out.whole_edge_at, r["errors"]) if a), None)
                    if at:
                        far = lambda e: sum((e[0][k] - at[k]) ** 2 for k in range(3))
                        worst = min(range(len(edges)), key=lambda n: far(edges[n]))
                        if far(edges[worst]) < 1e-4:
                            p3 = dict(p2, **{f.name: edges[:worst] + edges[worst + 1:]})
                            _d, r3 = _prefix(name, feats, choices, planes, constraints, p3, f.name, cli, tmp)
                            if r3 and not r3["errors"]:
                                p2, r = p3, r3
                if f.kind == "chamfer" and r and r["errors"]:
                    # the chain ran on along edges SolidWorks didn't name: without it, on every
                    # piece of each circle's rim
                    p3 = dict(p2, **{"nochain:" + f.name: True, f.name: fillets.whole_circles(d, edges, cli, tmp)})
                    _d, r3 = _prefix(name, feats, choices, planes, constraints, p3, f.name, cli, tmp)
                    if r3 and not r3["errors"]:
                        p2, r = p3, r3
                if not ok(r, i, planes) or not reachable(r, i):
                    continue
                yield from advance(choices, p2, r["volume"])
        if (f.kind == "fillet" and "round_cut:" + f.name not in picked
                and not any(k.startswith("round_cut:") for k in picked)):
            from .round_profiles import cut_plan
            for cut in (x for x in order[:i] if x.kind == "cut" and x.profile):
                sk = next((x.sketch for x in feats if x.name == cut.profile), None)
                if sk and cut_plan(cut, sk, f):
                    p2 = dict(picked, **{"round_cut:" + f.name: cut.name})
                    _d, r = _prefix(name, feats, choices, planes, constraints, p2, f.name, cli, tmp)
                    if ok(r, i, planes) and reachable(r, i):
                        yield from advance(choices, p2, r["volume"])

    yield from step(0, choices, {}, None, planes)


def tree_summary(feats: list | None) -> list[dict]:
    """The feature tree for the design's metadata: each feature's name, kind and whether it
    converted."""
    out = []
    for f in feats or []:
        status = "tbd" if f.kind == "tbd" or f.reason or (f.kind == "sketch" and (not f.sketch or not f.sketch.planes or f.sketch.problems)) else "read"
        if f.kind == "absorbed":
            status = "kept"   # in the tree, making no solid (an unused sketch, a reference axis …): no blocker
        item = {"name": f.name, "kind": f.kind, "status": status}
        if status in ("tbd", "kept") and f.reason:
            item["why"] = f.reason
        if status == "tbd":
            item["why"] = f.reason or ("; ".join(f.sketch.problems) if f.kind == "sketch" and f.sketch and f.sketch.problems else
                                       "sketch plane not read" if f.kind == "sketch" else "")
            if f.kind == "tbd":
                item["solidworks_class"] = f.cls
        out.append(item)
    return out
