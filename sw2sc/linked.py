"""A SolidWorks assembly as a folder of linked SolidCraft files.

Each part file becomes one `.scprt`, each subassembly one `.scasm` that links its children, and
the assembly itself the top one, with the tree and the names SolidWorks has. SolidCraft itself
writes every link (`solidcraft-cli`). The Python side of `sw2sc-linked`
(plugin/sw2sc-core/src/linked.rs).

`plan` lists the files to write from the assembly's component tree; `import_assembly` writes the
parts, then the assemblies from the bottom up, and reads the top one back to compare where every
part sits with where SolidWorks placed it. Each part is converted in a process of its own, so
that its tree can be given up after `part_time` seconds.
"""
from __future__ import annotations

import html
import io
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import zipfile
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field

from . import __version__, assembly_mates, assembly_patterns, fasteners, geometry, mates, model, solidcraft, swfile, verify
from .assembly_eval import Evaluator
from .solidcraft import METADATA_KEY

MAX_DEPTH = 32
# The most placements a link keeps with its components (SolidCraft's own limit).
MAX_PLACEMENTS = 20_000
# How far (mm, and as a rotation's entries) a placement may be off where SolidWorks has it.
PLACE_TOL = 1e-3
# What a rebuild is allowed where no limit per part is asked for.
NO_LIMIT = 10 ** 7


def basename(path: str) -> str:
    """The file name of a path SolidWorks saved (with either kind of slash)."""
    return re.split(r"[\\/]", path)[-1]


def stem(path: str) -> str:
    name = basename(path)
    return name.rsplit(".", 1)[0] if "." in name else name


def lookup_paths(root_file: str, saved: str) -> list[str]:
    """Where to look below the assembly's folder for a file its tree names, in turn: the path below
    the root's folder when SolidWorks saved it there, the saved path's ends with at least one
    folder (longest first, without the drive), its bare name."""
    out = []
    root_dir = re.split(r"[\\/](?=[^\\/]*$)", root_file)[0] if re.search(r"[\\/]", root_file) else ""
    root_dir = root_dir.lower().replace("/", "\\")
    if root_dir and saved.lower().replace("/", "\\").startswith(root_dir + "\\"):
        out.append(saved[len(root_dir) + 1:].replace("\\", "/"))
    parts = [p for p in re.split(r"[\\/]", saved) if p and not p.endswith(":") and p not in (".", "..")]
    out.extend("/".join(parts[k:]) for k in range(max(0, len(parts) - 1)))
    out.append(basename(saved))
    return out


class Files:
    """The files below a folder, by their lower-case names."""

    def __init__(self, root: str):
        self.root = os.path.abspath(root)
        self.by_name: dict[str, str] = {}
        self._index(self.root, 0)

    def _index(self, folder: str, depth: int) -> None:
        try:
            found = [os.path.join(folder, n) for n in os.listdir(folder)]
        except OSError:
            return
        # files before folders: of two files of one name, the one nearer the top
        for p in sorted(found, key=lambda p: (os.path.isdir(p), p)):
            if os.path.isdir(p):
                if depth < 64 and not os.path.islink(p):
                    self._index(p, depth + 1)
            else:
                self.by_name.setdefault(os.path.basename(p).lower(), p)

    def find(self, root_file: str, saved: str) -> str | None:
        """The file SolidWorks saved as `saved`: at its saved path below the folder, at that
        path's ends, else by its name anywhere below. `root_file` is the assembly's saved path."""
        if not saved:
            return None
        for way in lookup_paths(root_file, saved)[:-1]:
            p = os.path.normpath(os.path.join(self.root, way))
            if os.path.isfile(p):
                return p
        return self.by_name.get(basename(saved).lower())


@dataclass
class Doc:
    """A file to write, and what it is written from."""
    name: str
    source: str | None       # the SolidWorks file, or None when it wasn't found
    file: str                # its name, and the configuration placed
    configuration: str
    bounds: list | None      # the box SolidWorks saved for the configuration, mm
    out: str                 # the file to write, its name alone
    solid_of: int | None = None   # of a part: the configuration whose solid the file is to hold
    undetermined: bool = False    # the part file doesn't tell which solid is the configuration's
    several: bool = False         # the part file has several configurations
    fastener: fasteners.Match | None = None   # what SolidCraft's library has for it
    local: list | None = None     # set when the library's part is written: where it sits in the
                                  # SolidWorks part's own frame, m[column][row]


@dataclass
class Child:
    """A placement in an assembly."""
    target: tuple            # ("part", i) or ("assembly", i)
    name: str                # `bearing:3`, as SolidCraft names an occurrence
    transform: list          # m[column][row], mm
    hidden: bool


@dataclass
class Assembly:
    doc: Doc
    children: list[Child]
    unplaced: int            # placements that can't be linked at all


@dataclass
class Plan:
    parts: list[Doc] = field(default_factory=list)
    assemblies: list[Assembly] = field(default_factory=list)   # children first; the top one last
    notes: list[tuple] = field(default_factory=list)           # (what, subject, why)


def file_name(name: str) -> str:
    """A file name Windows, macOS and Linux all take."""
    clean = "".join("_" if ch < " " or "\x7f" <= ch <= "\x9f" or ch in '\\/:*?"<>|' else ch for ch in name)
    short = clean.strip().rstrip(".").rstrip()[:150] or "unnamed"
    head = short.split(".")[0].rstrip().upper()   # names Windows keeps for devices
    device = head in ("CON", "PRN", "AUX", "NUL") or (len(head) == 4 and head[:3] in ("COM", "LPT") and head[3] in "0123456789")
    return "_" + short if device else short


def _attrs(tag: str) -> dict:
    return {m[1]: html.unescape(m[2] if m[2] is not None else m[3])
            for m in re.finditer(r"""(\w+)\s*=\s*(?:"([^"]*)"|'([^']*)')""", tag)}


@dataclass
class Configs:
    """What a part file says of its configurations: its own list, by name, and those it holds a
    solid of."""
    ids: list = field(default_factory=list)
    solids: list = field(default_factory=list)

    @staticmethod
    def of(sw) -> "Configs":
        def listed(stream, tag, name, ident):
            out = []
            for m in re.finditer(rf"<{tag}\b[^>]*>", sw.xml(stream) or ""):
                a = _attrs(m[0])
                if name in a and a.get(ident, "").isdigit():
                    out.append((a[name], int(a[ident])))
            return out
        ids = (listed("swXmlContents/KeyWords", "Configuration", "Name", "id")
               or listed("swXmlContents/Features", "swConfiguration", "swName", "swID"))
        return Configs(ids, geometry.configurations_with_solid(sw))

    def solid_for(self, name: str) -> int | None:
        """The id of the solid that is configuration `name`'s, or None where the file doesn't
        tell. By name: a part can have been renumbered since the assembly was saved."""
        if len(self.ids) <= 1 and len(self.solids) == 1:   # nothing to choose
            return self.solids[0]
        found = next((i for n, i in self.ids if n == name), None)
        return found if found in self.solids else None


def _bounds(box) -> list | None:
    if not box or len(box) != 6 or not all(math.isfinite(v) for v in box):
        return None
    mm = [v * 1000.0 for v in box]
    return mm if all(mm[k] <= mm[k + 3] for k in range(3)) else None


def plan(tree: model.Tree, find, configs) -> Plan:
    """The files an assembly becomes. `find` gives a referenced file by the path SolidWorks saved,
    `configs` what a part file says of its configurations."""
    out = Plan()
    done: dict = {}
    part_of: dict = {}
    read: dict = {}
    configurations: dict = {}
    open_ids: set = set()
    names: set = set()

    def file_key(saved):
        return (find(saved) or saved).lower()

    # the part files placed in several configurations, a screw's sizes
    placed: dict = {}
    for mid, m in tree.models.items():
        if m.doc_type != "ASSEMBLY" and mid != tree.root:
            placed.setdefault(file_key(m.file_path), set()).add(m.configuration)
    several_files = {k for k, v in placed.items() if len(v) > 1}

    def out_name(name, hint, extension):
        base = file_name(name)
        tries = [base] + ([file_name(f"{base} [{hint}]")] if hint else [])
        n = 2
        while True:
            for t in tries:
                f = f"{t}.{extension}"
                if f.lower() not in names:
                    names.add(f.lower())
                    return f
            tries, n = [f"{base} ({n})"], n + 1

    def doc(mid, extension):
        m = tree.models[mid]
        name = stem(m.file_path) if m.file_path else m.name
        hint = m.configuration if extension == "scasm" else ""
        return Doc(name, find(m.file_path), basename(m.file_path), m.configuration, _bounds(m.bbox),
                   out_name(name, hint, extension))

    def part(mid):
        m = tree.models[mid]
        key_file = file_key(m.file_path)
        source = find(m.file_path)
        if key_file not in read:
            read[key_file] = configs(source) if source else Configs()
        solid, several = read[key_file].solid_for(m.configuration), len(read[key_file].ids) > 1
        # a file of its own for each configuration whose solid is known; the others share one
        split = key_file in several_files
        match = fasteners.convert(m.configuration, basename(m.file_path))
        match = match if isinstance(match, fasteners.Match) else None
        # a fastener whose solid can't be had gets a file per size, for the library's part
        own = split and solid is None and match is not None
        key = (key_file, solid if split and not own else m.configuration if own else None)
        i = part_of.get(key)
        if i is None:
            d = doc(mid, "scprt")
            d.solid_of, d.several, d.fastener = solid, several, match
            d.undetermined = source is not None and solid is None
            if split and (solid is not None or own):
                d.name = m.configuration if m.configuration.startswith(d.name) else f"{d.name} [{m.configuration}]"
                names.discard(d.out.lower())
                d.out = out_name(d.name, "", "scprt")
            out.parts.append(d)
            i = part_of[key] = len(out.parts) - 1
        confs = configurations.setdefault(i, [])
        if m.configuration not in confs:
            confs.append(m.configuration)
        return ("part", i)

    def add(mid, depth):
        if mid in done:
            return done[mid]
        m = tree.models.get(mid)
        if m is None:
            return None
        if depth > 0 and m.doc_type != "ASSEMBLY":
            done[mid] = part(mid)
            return done[mid]
        if depth > MAX_DEPTH or mid in open_ids:
            return None
        open_ids.add(mid)
        # its name is taken before its children's, so the upper files keep the plain names
        d = doc(mid, "scasm")
        children, unplaced = [], 0
        for r in m.refs:
            name = f"{r.name}:{r.number}"
            where = f"{name} in {d.name}"
            transform = solidcraft._matrix(r.transform)
            if transform is None:
                out.notes.append(("Not placed", where, "its transform is not a placement (a mirror or a scale)"))
                unplaced += 1
                continue
            target = add(r.model_ref, depth + 1)
            if target is None:
                out.notes.append(("Not placed", where, "its definition is missing, or contains itself"))
                unplaced += 1
            else:
                children.append(Child(target, name, transform, r.hidden or r.suppressed))
            if r.suppressed:
                out.notes.append(("Hidden", where, "suppressed in SolidWorks"))
        open_ids.discard(mid)
        out.assemblies.append(Assembly(d, children, unplaced))
        done[mid] = ("assembly", len(out.assemblies) - 1)
        return done[mid]

    add(tree.root, 0)
    for i, d in enumerate(out.parts):
        if d.source is None:
            out.notes.append(("Part not found", d.name, f"{d.file} isn't in the assembly's folder or below it"))
        confs = configurations[i]
        if len(confs) > 1:
            out.notes.append(("One solid for several configurations", d.name,
                              f"the part file doesn't tell which solid is each one's; placed as {', '.join(confs)}"))
    return out


def placements(p: Plan) -> int:
    """How many placements an assembly has with everything in it."""
    n: list[int] = []
    for a in p.assemblies:
        n.append(a.unplaced + sum(1 + (n[c.target[1]] if c.target[0] == "assembly" else 0) for c in a.children))
    return n[-1] if n else 0


def colour_of(component: dict) -> str | None:
    """The RAL colour a part without a solid names."""
    texts = (component.get("name"), component.get("properties", {}).get("Benennung"),
             component.get("metadata", {}).get("description"))
    for t in texts:
        m = re.search(r"RAL\s*([0-9]{4})\s*(?:-\s*)?(\S.*)?$", (t or "").strip())
        if m:
            return f"RAL {m[1]} {m[2].strip()}" if m[2] else f"RAL {m[1]}"
    return None


def as_part_file(design: dict) -> dict:
    """A converted part as a part file has it: its features, properties and colours in the design
    itself, not in a component of it."""
    component = design["components"][0] if design.get("components") else {}
    features = [{k: v for k, v in f.items() if k != "component"} for f in design.get("features", [])]
    design = dict(design, features=features, components=[], occurrences=[])
    meta = dict(design.get("metadata", {}))
    for key, value in component.get("metadata", {}).items():
        if isinstance(meta.get(key), dict) and isinstance(value, dict):
            meta[key] = {**meta[key], **{k: v for k, v in value.items() if v != ""}}
        else:
            meta[key] = value
    if component.get("properties"):
        meta.setdefault(METADATA_KEY, {})["properties"] = component["properties"]
    design["metadata"] = meta
    return design


# -- a part, in a process of its own -------------------------------------------------------------

class _NoIndex:
    def find(self, sw_path, near=None):
        return None


def convert_part(job: dict) -> dict:
    """Converts the part of `job` and writes its design to `job["out"]`; returns what to say of
    it: {"tree": bool, "notes": [[what, subject, why]], "colour": str|None, "error": str|None}."""
    source, name = job["source"], job["name"]
    if job.get("solid_of") is not None:
        swfile.keep_configuration(source, job["solid_of"])
    verify.TIME_BUDGET = job.get("part_time") or NO_LIMIT
    design, rep = solidcraft.convert(source, index=_NoIndex(), feature_tree=job["features"])
    said = {"tree": False, "notes": [], "colour": None, "error": None}
    if not design["features"]:
        said["colour"] = colour_of(design["components"][0]) if design["components"] else None
        said["error"] = next((w for w in rep.warnings), "no geometry in the part")
        return said
    said["tree"] = any(f["type"] != "import" for f in design["features"])
    for f in design["features"]:
        if f["type"] == "import" and f["name"] == stem(source):
            f["name"] = name
    left_out = rep.stats.get("faces_left_out", 0)
    if left_out:
        said["notes"].append(["Faces left out of the solid", name, f"{left_out} faces left out; the body will be open"])
    if job["features"] and not said["tree"]:
        said["notes"].append(["No feature tree", name, rep.stats.get("feature_tree", "the part comes in as its solid")])
    said["notes"].extend(["Not the original shape", name, w] for w in rep.warnings if ": suppressed, so the shape differs" in w)
    design = as_part_file(design)
    design["name"] = name
    if job.get("own"):
        design["metadata"].setdefault(METADATA_KEY, {})["configuration"] = job["configuration"]
    with open(job["out"], "w", encoding="utf-8") as fh:
        json.dump(design, fh, ensure_ascii=False, allow_nan=False)
    return said


class Runner:
    """Runs `solidcraft-cli` with command scripts, its files in a folder of its own."""

    def __init__(self, cli: str, folder: str):
        self.cli, self.dir = cli, folder
        self.n, self.lock = 0, threading.Lock()

    def number(self) -> int:
        with self.lock:
            self.n += 1
            return self.n

    def run(self, design_in: str | None, commands: list) -> list:
        """The commands' replies, in order."""
        k = self.number()
        script, reply = os.path.join(self.dir, f"{k}.json"), os.path.join(self.dir, f"{k}-reply.json")
        with open(script, "w", encoding="utf-8") as fh:
            json.dump(commands, fh)
        args = [self.cli, "run", script] + (["--in", design_in] if design_in else [])
        args += ["--results", "--allow-errors", "--quiet", "--validation", "off", "--json-out", reply]
        out = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True)
        try:
            with open(reply, encoding="utf-8") as fh:
                got = json.load(fh)
        except (OSError, ValueError):
            got = None
        for p in (script, reply):
            if os.path.exists(p):
                os.remove(p)
        replies = got if isinstance(got, list) else (got or {}).get("results", [])
        if out.returncode != 0 or len(replies) != len(commands):
            lines = out.stderr.decode("utf-8", "replace").splitlines()
            raise OSError(next((l for l in lines if "error" in l), lines[-1] if lines else "no reply")[:400])
        return replies


@dataclass
class PartDone:
    bodies: int = 0
    unsure: bool = False     # its solid may not be that of the configuration placed
    tree: bool = False
    colour: str | None = None
    notes: list = field(default_factory=list)


def _refusal(timeline) -> str | None:
    return next((f["error"][:400] for f in timeline or [] if isinstance(f.get("error"), str)), None)


def _bounds_of(bodies) -> list | None:
    boxes = [b["bbox"]["min"] + b["bbox"]["max"] for b in bodies or [] if b.get("bbox")]
    if not boxes:
        return None
    return [min(b[k] for b in boxes) for k in range(3)] + [max(b[k] for b in boxes) for k in range(3, 6)]


def _fits(have, want) -> bool:
    """Whether a solid's box agrees with the one SolidWorks saved, side by side: a smaller solid
    of another configuration would lie inside it."""
    tolerance = 0.3 + 0.02 * max(0.0, *(want[k + 3] - want[k] for k in range(3)))
    return all(abs(have[k] - want[k]) <= tolerance for k in range(6))


def _spans(b) -> str:
    return f"from ({b[0]:.1f}, {b[1]:.1f}, {b[2]:.1f}) to ({b[3]:.1f}, {b[4]:.1f}, {b[5]:.1f}) mm"


@dataclass
class Options:
    features: bool = True          # rebuild each part's tree where it matches the solid
    part_time: int = 300           # seconds a part's tree may take; 0: no limit
    joints: bool = True
    jobs: int = 4
    overwrite: bool = False


def _child(job: dict, runner: Runner, limit: int) -> dict:
    """`convert_part` in a process of its own, ended after `limit` seconds (0: never)."""
    k = runner.number()
    folder = os.path.join(runner.dir, f"job-{k}")
    os.makedirs(folder)
    path, reply = os.path.join(folder, "job.json"), os.path.join(folder, "reply.json")
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(job, fh)
    package = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    env = dict(os.environ, TEMP=folder, TMP=folder, TMPDIR=folder,
               PYTHONPATH=os.pathsep.join(p for p in (package, os.environ.get("PYTHONPATH")) if p))
    out = subprocess.run([sys.executable, "-m", "sw2sc.linked", path, reply], stdin=subprocess.DEVNULL,
                         capture_output=True, env=env, timeout=limit or None)
    if out.returncode != 0:
        lines = out.stderr.decode("utf-8", "replace").strip().splitlines()
        raise OSError(lines[-1][:400] if lines else f"ended with code {out.returncode}")
    with open(reply, encoding="utf-8") as fh:
        return json.load(fh)


def library_part(d: Doc, folder: str, runner: Runner, done: PartDone) -> bool:
    """Writes `d` as SolidCraft's own fastener, sized by the Toolbox configuration's designation,
    when it fills the box SolidWorks saved. Sets `d.local`; False when nothing was written."""
    m = d.fastener
    if m is None or d.bounds is None:
        return False
    work = os.path.join(runner.dir, f"part-{runner.number()}.json")
    try:
        # the assembly calls the fastener what SolidWorks did: its configuration is its designation
        called = d.configuration.strip()
        r = runner.run(None, [
            {"command": "parts.insert", "params": {**m.params(), "name": called}},
            {"command": "component.metadata.set", "params": {"component": called, "part_number": called}},
            {"command": "document.inspect", "params": {"measure": True, "bodies": True, "sketch_counts": False, "history": False}},
            {"command": "file.save_as", "params": {"path": work, "format": "json", "overwrite": True}},
        ])
        have = _bounds_of(r[2].get("bodies"))
        local = fasteners.placement(m.family, have, d.bounds, m.fit) if have else None
        if local is None:
            done.notes.append(("Library fastener not used", d.name,
                               f"SolidCraft's {m.family} {m.size} isn't the size SolidWorks saved for {d.configuration}"))
            return False
        with open(work, encoding="utf-8") as fh:
            design = as_part_file(json.load(fh))
        design["name"] = d.name
        design["metadata"].setdefault(METADATA_KEY, {})["configuration"] = d.configuration
        with open(work, "w", encoding="utf-8") as fh:
            json.dump(design, fh, ensure_ascii=False, allow_nan=False)
        r = runner.run(work, [
            {"command": "document.inspect", "params": {"measure": True, "bodies": True, "sketch_counts": False, "history": False}},
            {"command": "file.save_as", "params": {"path": os.path.join(folder, d.out), "overwrite": True}},
        ])
        bodies = len(r[0].get("bodies") or [])
    except (OSError, ValueError, KeyError) as e:
        done.notes.append(("Library fastener not used", d.name, str(e)))
        return False
    finally:
        if os.path.exists(work):
            os.remove(work)
    if not bodies or _refusal(r[0].get("timeline")):
        return False
    d.local = local
    done.bodies, done.tree, done.unsure, done.colour = bodies, True, False, None
    differs = f" ({m.fit}: {m.note})" if m.fit != fasteners.SAME and m.note else f" ({m.fit})" if m.fit != fasteners.SAME else ""
    done.notes.append(("SolidCraft fastener in place of the part", d.name, f"{d.configuration}: {m.family} {m.size}{differs}"))
    return True


def write_part(d: Doc, folder: str, options: Options, runner: Runner) -> PartDone:
    done = PartDone()
    # no file, or no telling which of its solids is this size: the library's fastener is nearer
    if (d.source is None or d.undetermined) and library_part(d, folder, runner, done):
        return done
    if d.source is None:
        return done
    if d.undetermined:
        done.unsure = True
        done.notes.append(("Configuration's solid not determined", d.name,
                           f"the part file doesn't tell which of its solids is {d.configuration}, "
                           "the configuration placed; its first is used"))
    work = os.path.join(runner.dir, f"part-{runner.number()}.solidcraft")
    job = {"source": d.source, "name": d.name, "solid_of": d.solid_of, "own": d.solid_of is not None,
           "configuration": d.configuration, "features": options.features,
           "part_time": options.part_time, "out": work}
    said, why = None, None
    if options.features:
        try:
            said = _child(job, runner, options.part_time)
        except subprocess.TimeoutExpired:
            why = f"rebuilding it took more than {options.part_time} s"
        except (OSError, ValueError):
            why = "the converter failed while rebuilding it"
        if why:
            done.notes.append(("No feature tree", d.name, f"{why}; it comes in as its solid"))
    if said is None:
        try:
            said = _child(dict(job, features=False), runner, 0)
        except (OSError, ValueError) as e:
            said = {"error": str(e), "colour": None, "notes": [], "tree": False}
    done.notes.extend(tuple(n) for n in said["notes"])
    if said["error"]:
        done.colour = said["colour"]
        if done.colour is None:
            done.notes.append(("Part without geometry", d.name, said["error"]))
        return done
    done.tree = said["tree"]
    try:
        r = runner.run(work, [
            {"command": "document.inspect", "params": {"measure": True, "bodies": True, "sketch_counts": False, "history": False}},
            {"command": "file.save_as", "params": {"path": os.path.join(folder, d.out), "overwrite": True}},
        ])
    except OSError as e:
        done.notes.append(("Part not written", d.name, str(e)))
        return done
    finally:
        if os.path.exists(work):
            os.remove(work)
    done.bodies = len(r[0].get("bodies") or [])
    # SolidCraft can refuse a solid and still save the file, empty or short of a body
    refused = _refusal(r[0].get("timeline"))
    if done.bodies == 0 or refused:
        done.unsure = True
        done.notes.append(("Part SolidCraft couldn't build", d.name, refused or "it shows no body"))
    # the solid against the box SolidWorks saved for the configuration, where there is one to mix up
    have = _bounds_of(r[0].get("bodies"))
    if d.several and d.bounds and have and not _fits(have, d.bounds):
        if library_part(d, folder, runner, done):
            return done
        done.unsure = True
        done.notes.append(("Not the size SolidWorks saved", d.name,
                           f"its solid runs {_spans(have)}, SolidWorks' box for {d.configuration} {_spans(d.bounds)}"))
    return done


# -- the assemblies ------------------------------------------------------------------------------

def read_design(data: bytes) -> tuple[list | None, dict]:
    """A saved design: (the zip's entries, or None for bare JSON, the design)."""
    if not data.startswith(b"PK"):
        return None, json.loads(data)
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        entries = [(n, z.read(n)) for n in z.namelist()]
    return entries, json.loads(dict(entries)["document.json"])


def write_design(path: str, entries: list | None, design: dict) -> None:
    text = json.dumps(design, ensure_ascii=False, allow_nan=False).encode("utf-8")
    if entries is None:
        with open(path, "wb") as fh:
            fh.write(text)
        return
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, data in entries:
            # (1980-01-01: the same design gives the same file)
            info = zipfile.ZipInfo(name)
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, text if name == "document.json" else data)


def _apart(a, b) -> float:
    """The largest difference between two placements' numbers."""
    x = [v for c in a or [] for v in c]
    y = [v for c in b or [] for v in c]
    if len(x) != 16 or len(y) != 16:
        return math.inf
    return max(abs(p - q) for p, q in zip(x, y))


def compose(a, b) -> list:
    """`a` after `b`, both `m[column][row]`."""
    return [[sum(a[k][r] * b[c][k] for k in range(4)) for r in range(4)] for c in range(4)]


def row_major(m) -> list:
    """`m[column][row]` as the twelve numbers `component.insert_design` takes, row by row."""
    return [m[c][r] for r in range(3) for c in range(4)]


def matched(wanted, found) -> list:
    """Which of the placements SolidCraft has is each of the plan's: one of the same part at the
    same place, each taken once. Both lists hold (component name, transform)."""
    free = [True] * len(found)
    out = []
    for name, at in wanted:
        def named(have):   # (a name taken already has a number after it: `shim (2)`)
            return have == name or (have.startswith(name + " (") and have.endswith(")"))
        i = next((i for i, (have, t) in enumerate(found) if free[i] and named(have) and _apart(t, at) < PLACE_TOL), None)
        if i is not None:
            free[i] = False
        out.append(i)
    return out


@dataclass
class AssemblyDone:
    written: bool = False
    joints: int = 0
    patterns: int = 0
    patterns_taken: int = 0
    notes: list = field(default_factory=list)


@dataclass
class Outcome:
    top: str = ""
    parts: int = 0
    parts_with_features: int = 0
    library: int = 0             # parts written as SolidCraft's own fasteners
    assemblies: int = 0
    joints: int = 0
    patterns: int = 0            # SolidWorks' component patterns, and those carried over
    patterns_taken: int = 0
    placements: int = 0          # parts SolidWorks places, and those SolidCraft shows there
    matching: int = 0
    notes: list = field(default_factory=list)

    def to_json(self) -> dict:
        return {"top": os.path.basename(self.top), "parts": self.parts, "parts_with_features": self.parts_with_features,
                "library_fasteners": self.library,
                "assemblies": self.assemblies, "joints": self.joints, "patterns": self.patterns,
                "patterns_taken": self.patterns_taken, "placements": self.placements, "matching": self.matching,
                "notes": [{"what": w, "subject": s, "why": y} for w, s, y in self.notes]}


def local_patterns(sw) -> list[str]:
    """The names of an assembly's own component patterns."""
    out = []
    for m in re.finditer(r"<Feature\b([^>]*?)/?>", sw.xml("swXmlContents/KeyWords") or ""):
        a = _attrs(m[1])
        t = a.get("Type", "")
        if t.startswith(("Local", "Lokales")) and ("Pattern" in t or "Muster" in t):
            out.append(a.get("Name", ""))
    return out


class _Index:
    """`solidcraft.convert`'s way of finding files, as the linked import finds them."""

    def __init__(self, files: Files, root_file: str):
        self.files, self.root_file = files, root_file

    def find(self, sw_path, near=None):
        return self.files.find(self.root_file, sw_path)


class Writer:
    def __init__(self, plan: Plan, folder: str, runner: Runner, parts: list[PartDone], options: Options):
        self.plan, self.folder, self.runner, self.parts, self.options = plan, folder, runner, parts, options

    def doc(self, target) -> Doc:
        return self.plan.parts[target[1]] if target[0] == "part" else self.plan.assemblies[target[1]].doc

    def name(self, target) -> str:
        """What SolidCraft calls the component it links the target's file as: the file's name."""
        return self.doc(target).out.rsplit(".", 1)[0]

    def placed(self, a: Assembly, full: list) -> list[Child]:
        """The children an assembly file links: those with a file and something in it."""
        return [c for c in a.children
                if (self.parts[c.target[1]].bodies > 0 if c.target[0] == "part" else full[c.target[1]])]

    def source_of(self, a: Assembly, saved: str) -> str | None:
        """The file of a part placed in the assembly, by the path SolidWorks saved. None where
        parts of that name come from different files."""
        wanted = basename(saved).lower()
        found = {d.source for c in a.children if c.target[0] == "part"
                 for d in [self.doc(c.target)] if d.source and d.local is None and d.file.lower() == wanted}
        return found.pop() if len(found) == 1 else None

    def write(self, index: int, full: list) -> AssemblyDone:
        a, done = self.plan.assemblies[index], AssemblyDone()
        children = self.placed(a, full)
        if not children:
            done.notes.append(("Assembly left out", a.doc.name, "nothing placed in it has geometry"))
            return done
        path = os.path.join(self.folder, a.doc.out)
        seen, steps = set(), []
        for c in children:
            p = {"path": os.path.join(self.folder, self.doc(c.target).out), "matrix": row_major(c.transform), "tolerance": 1e-6}
            if c.target[0] == "assembly":
                p["structure"] = True
            if c.target in seen:
                p["reuse"] = True
            seen.add(c.target)
            steps.append({"command": "component.insert_design", "params": p})
        steps.append({"command": "file.save_as", "params": {"path": path, "linked_bodies": False, "overwrite": True}})
        try:
            replies = self.runner.run(None, steps)
        except OSError as e:
            done.notes.append(("Assembly not written", a.doc.name, str(e)))
            return done
        ids = [r.get("occurrence", 0) for r in replies[:len(children)]]
        joints = None
        if a.doc.source and self.options.joints:
            try:
                joints = self.joints_of(a)
            except Exception as e:   # hostile or odd input must not lose the assembly
                done.notes.append(("Mates left out", a.doc.name, f"they couldn't be read ({type(e).__name__}: {e})"))
        for m, why in (joints or {}).get("left_out", []):
            done.notes.append(("Mate left out", f"{m} in {a.doc.name}", why))
        try:
            with open(path, "rb") as fh:
                saved = fh.read()
        except OSError:
            done.notes.append(("Assembly not written", a.doc.name, "the saved file couldn't be read back"))
            return done
        try:
            patterns = self.patterns_of(a, saved, children, ids, done)
        except Exception as e:
            patterns = None
            done.notes.append(("Component patterns kept as placements", a.doc.name, f"{type(e).__name__}: {e}"))
        with_j = bool(joints and joints["joints"])
        # patterns and joints only where every part stays: SolidCraft applies both as it opens the
        # file. Each try starts from the file as saved
        tries = [(j, p) for j, p in ((True, True), (False, True), (True, False), (False, False))
                 if (not j or with_j) and (not p or patterns)]
        for use_j, use_p in tries:
            try:
                count = self.finish(a, path, saved, children, ids, full,
                                    joints if use_j else None, patterns if use_p else None)
            except (OSError, ValueError, KeyError, zipfile.BadZipFile) as e:
                done.notes.append(("Assembly not written", a.doc.name, str(e)))
                return done
            if (use_j or use_p) and not self.stays(path, children, ids):
                continue
            done.joints = count
            done.patterns_taken = len(patterns["names"]) if use_p else 0
            if not use_j and with_j:
                done.notes.append(("Joints left out", a.doc.name,
                                   f"with its {len(joints['joints'])} joints a part moves from where SolidWorks placed it"))
            if not use_p and patterns:
                done.notes.append(("Component patterns kept as placements", f"{', '.join(patterns['names'])} in {a.doc.name}",
                                   "with them SolidCraft moves a part from where SolidWorks placed it"))
            break
        done.written = True
        return done

    def joints_of(self, a: Assembly) -> dict | None:
        """The assembly's mates as joints between its own placements, by their names."""
        sw = swfile.SwFile(a.doc.source)
        saved = mates.read(sw)
        if not saved:
            return None
        files = Files(os.path.dirname(a.doc.source))
        tree = model.parse_tree(sw.xml("swXmlContents/COMPINSTANCETREE"))
        root_file = tree.models[tree.root].file_path
        design, rep = solidcraft.convert(a.doc.source, with_geometry=False, index=_Index(files, root_file))
        # a stand-in for each part's solid: what the check puts its cubes on
        nid = design["next_id"]
        stand_ins, part_files = [], {}
        for c in design["components"]:
            if c["metadata"][METADATA_KEY].get("document_type") == "ASSEMBLY":
                continue
            stand_ins.append({"id": nid, "name": c["name"], "suppressed": False, "component": c["id"], "type": "import"})
            nid += 1
            source = self.source_of(a, rep.model_paths.get(c["id"], ""))
            if source:
                part_files[c["id"]] = (source, c["name"])
        design.update(features=stand_ins, next_id=nid)
        ev = Evaluator(self.runner.cli, checks=600)
        try:
            _, left_out = assembly_mates.add_joints(saved, design, ev, part_files, rep.model_paths, frames=True)
        finally:
            ev.close()
        top = [o for o in design["occurrences"] if o["parent"] == 0]
        names = {o["id"]: o["name"] for o in top}
        out = []
        for j in design.get("assembly", {}).get("joints", []):
            j = dict(j)
            for s in ("a", "b"):
                ident = j[s].get("occurrence") or 0
                j[s] = dict(j[s], occurrence=names.get(ident) if ident else 0)
            out.append(j)
        return {"joints": out, "params": design.get("params", []), "left_out": left_out,
                "loose": {o["name"] for o in top if o.get("grounded") is False}}

    def patterns_of(self, a: Assembly, saved: bytes, children, ids, done: AssemblyDone) -> dict | None:
        """The assembly's own component patterns over its placements; counts and explains them."""
        if not a.doc.source:
            return None
        sw = swfile.SwFile(a.doc.source)
        all_names = local_patterns(sw)
        done.patterns = len(all_names)
        if not all_names:
            return None
        file = read_design(saved)[1]
        component = {o["id"]: o["component"] for o in file.get("occurrences", [])}
        comps, places = [], []
        for c, ident in zip(children, ids):
            cid = component[ident]
            if cid not in comps:
                comps.append(cid)
            places.append({"id": ident, "component": cid, "parent": 0, "name": c.name, "transform": c.transform, "grounded": True})
        design = {"format": file["format"], "name": a.doc.name, "units": "mm", "params": [],
                  "components": [{"id": c, "name": f"part {c}", "parent": 0} for c in comps],
                  "occurrences": places, "features": [{"component": c} for c in comps], "next_id": file["next_id"]}
        ev = Evaluator(self.runner.cli, checks=600)
        try:
            names, left = assembly_patterns.add_patterns(sw.xml("swXmlContents/KeyWords"), mates.read(sw), design, ev)
        finally:
            ev.close()
        for p, why in left:
            done.notes.append(("Component pattern kept as placements", f"{p} in {a.doc.name}", why))
        for p in all_names:
            if p not in names and all(p != l[0] for l in left):
                done.notes.append(("Component pattern kept as placements", f"{p} in {a.doc.name}",
                                   "not a linear or circular pattern with a count and spacing that can be read"))
        if not names:
            return None
        features = [f for f in design["features"] if f.get("type") == "pattern"]
        return {"names": names, "features": features, "params": design["params"],
                "made": {o for f in features for o in f.get("occurrences", [])}, "next_id": design["next_id"]}

    def stays(self, path: str, children, ids) -> bool:
        """Whether the saved file opens with each of its placements where it belongs."""
        try:
            r = self.runner.run(path, [{"command": "component.list", "params": {}}])
        except OSError:
            return False
        top = {o.get("id"): o.get("transform") for o in (r[0]["components"][0].get("children") or [])}
        return all(i in top and _apart(top[i], c.transform) < PLACE_TOL for c, i in zip(children, ids))

    def finish(self, a, path, saved, children, ids, full, joints, patterns) -> int:
        """Writes into the saved file what its commands don't: the placements' names, which are
        held, what is hidden, the assembly's properties and its joints. Returns how many joints."""
        entries, d = read_design(saved)
        names = {i: c.name for c, i in zip(children, ids)}
        id_of = {c.name: i for c, i in zip(children, ids)}
        hidden: list = []
        self.below(d, 0, a, ids, full, [], names, hidden)
        for o in d.get("occurrences", []):
            name = names.get(o["id"])
            if name is None:
                continue
            if not o.get("parent"):
                o["grounded"] = not (joints and name in joints["loose"])
            o["name"] = name
        visibility = dict(d.get("visibility") or {})
        visibility.pop("hidden_occurrences", None)
        if hidden:
            visibility["hidden_occurrences"] = hidden
        if visibility:
            d["visibility"] = visibility
        else:
            d.pop("visibility", None)
        self.properties(a, d)
        if patterns:
            # what a pattern makes is held by the pattern, not where it was put
            for o in d.get("occurrences", []):
                if o["id"] in patterns["made"]:
                    o["grounded"] = False
            d["features"] = d.get("features", []) + patterns["features"]
            d["params"] = d.get("params", []) + patterns["params"]
            d["next_id"] = max(patterns["next_id"], d.get("next_id", 1))
        count = 0
        if joints:
            nid = d.get("next_id", 1)
            listed = []
            for j in joints["joints"]:
                j = dict(j)
                sides = [id_of.get(n) if isinstance(n, str) else n for n in (j["a"]["occurrence"], j["b"]["occurrence"])]
                if any(s is None for s in sides):
                    continue
                j["a"] = dict(j["a"], occurrence=sides[0])
                j["b"] = dict(j["b"], occurrence=sides[1])
                # where the parts are now is where the file opens: without these a joint opens at
                # nought, and swings its part
                j.update(id=nid, base_values=j.get("values"), captured=j.get("values"))
                nid += 1
                listed.append(j)
            count = len(listed)
            d["next_id"] = nid
            d["assembly"] = {"joints": listed, "rigid_groups": (d.get("assembly") or {}).get("rigid_groups", [])}
            d["params"] = d.get("params", []) + joints["params"]
        write_design(path, entries, d)
        return count

    def below(self, d, component, a, ids, full, at, names, hidden) -> None:
        """The names SolidWorks gives the placements below `component`, which holds `a`'s
        children, and the whole path of each hidden one. `ids`: their occurrences, where known."""
        children = self.placed(a, full)
        inside = [o for o in d.get("occurrences", []) if (o.get("parent") or 0) == component]
        if ids:
            found = [next((o for o in inside if o["id"] == i), None) for i in ids]
        else:
            title = {c["id"]: c["name"] for c in d.get("components", [])}
            have = [(title.get(o["component"], ""), o["transform"]) for o in inside]
            want = [(self.name(c.target), c.transform) for c in children]
            found = [None if i is None else inside[i] for i in matched(want, have)]
        for c, o in zip(children, found):
            if o is None:
                continue
            names[o["id"]] = c.name
            at.append(o["id"])
            if c.hidden:
                hidden.append(list(at))
            if c.target[0] == "assembly":
                self.below(d, o.get("component", -1), self.plan.assemblies[c.target[1]], [], full, at, names, hidden)
            at.pop()

    def properties(self, a: Assembly, d: dict) -> None:
        """The assembly's part number, description, and the colours placed in it as its finish."""
        meta = {METADATA_KEY: {"converter": f"sw2sc {__version__} (linked files)", "file": a.doc.file,
                               "configuration": a.doc.configuration, "document_type": "ASSEMBLY"}}
        if a.doc.source:
            try:
                fields, free = solidcraft._split_props(model.load(a.doc.source).properties)
                meta.update(fields)
                if free:
                    meta[METADATA_KEY]["properties"] = free
            except Exception:
                pass
        colours = sorted({self.parts[c.target[1]].colour for c in a.children
                          if c.target[0] == "part" and self.parts[c.target[1]].colour})
        if colours:
            meta["finish"] = ", ".join(colours)
        d["metadata"] = meta
        d["name"] = a.doc.name

    def compare(self, listing: dict, full: list, out: Outcome) -> None:
        """Compares the top assembly as SolidCraft opens it with the plan: every part's placement,
        at every depth, and its bodies."""
        comps = {c["id"]: c for c in listing.get("components", [])}
        self._compare(comps, 0, len(self.plan.assemblies) - 1, "", full, out)

    def _compare(self, comps, component, assembly, at, full, out) -> None:
        a = self.plan.assemblies[assembly]
        inside = (comps.get(component) or {}).get("children") or []
        children = self.placed(a, full)
        have = [((comps.get(o.get("component")) or {}).get("name", ""), o.get("transform")) for o in inside]
        want = [(self.name(c.target), c.transform) for c in children]
        linked = {id(c): None if i is None else inside[i] for c, i in zip(children, matched(want, have))}
        out.placements += a.unplaced   # SolidWorks places these too
        for c in a.children:           # every child SolidWorks places, linked or not
            found = linked.get(id(c))
            path = at + c.name
            why = None
            if c.target[0] == "part":
                part = self.parts[c.target[1]]
                if part.bodies == 0 and part.colour:   # no solid in SolidWorks either
                    continue
                bodies = len((comps.get(found.get("component")) or {}).get("bodies") or []) if found else 0
                if part.bodies == 0:
                    why = "left out: it has no body"
                elif found is None:
                    why = "not at its place"
                elif bodies != part.bodies:
                    why = f"{bodies} of its {part.bodies} bodies"
                elif part.unsure:
                    why = "its solid may not be the one SolidWorks shows"
                else:
                    out.matching += 1
                out.placements += 1
            elif found is None:
                why = "not at its place" if id(c) in linked else "left out"
            if why:
                out.notes.append(("Not as SolidWorks has it", path, why))
            if c.target[0] == "assembly":
                self._compare(comps, found.get("component", -1) if found else -1, c.target[1], path + "/", full, out)


def import_assembly(source: str, parts_root: str, folder: str, options: Options, cli: str, say) -> Outcome:
    """Imports `source` (a `.sldasm`) into `folder`, its parts looked for below `parts_root`."""
    source = os.path.abspath(source)
    sw = swfile.SwFile(source)
    xml = sw.xml("swXmlContents/COMPINSTANCETREE")
    tree = model.parse_tree(xml) if xml else None
    if tree is None:
        raise ValueError("the assembly has no component tree")
    files = Files(parts_root)
    root_file = tree.models[tree.root].file_path if tree.root in tree.models else ""

    def configs(path):
        try:
            return Configs.of(swfile.SwFile(path))
        except (OSError, swfile.SwFormatError):
            return Configs()

    p = plan(tree, lambda f: files.find(root_file, f), configs)
    if not p.assemblies:
        raise ValueError("the assembly has nothing in it")
    p.assemblies[-1].doc.source = source   # the file asked for, under the name it has now
    if placements(p) > MAX_PLACEMENTS:
        raise ValueError(f"more than {MAX_PLACEMENTS} placements: SolidCraft doesn't take a link that large")
    folder = os.path.abspath(folder)
    os.makedirs(folder, exist_ok=True)
    if not options.overwrite and os.listdir(folder):
        raise ValueError(f"{folder} isn't empty: choose a new folder, or --overwrite")
    tmp = tempfile.mkdtemp(prefix="sw2sc-linked-")
    try:
        runner = Runner(cli, tmp)
        out = Outcome(notes=list(p.notes))
        say(f"{len(p.parts)} parts, {len(p.assemblies)} assemblies")
        lock, count = threading.Lock(), [0]

        def one(d):
            t = time.monotonic()
            r = write_part(d, folder, options, runner)
            with lock:
                count[0] += 1
                n = count[0]
            if options.features:
                got = "feature tree" if r.tree else "solid only" if r.bodies else "no body"
                say(f"part {n} of {len(p.parts)}: {d.name}: {got} ({time.monotonic() - t:.0f} s)")
            elif n % 10 == 0 or n == len(p.parts):
                say(f"parts: {n} of {len(p.parts)}")
            return r

        with ThreadPoolExecutor(max(1, options.jobs)) as pool:
            parts = list(pool.map(one, p.parts))
            for r in parts:
                out.notes.extend(r.notes)
            # a library fastener has its own frame: its placements turn and move it to the part's
            for a in p.assemblies:
                for c in a.children:
                    if c.target[0] == "part" and p.parts[c.target[1]].local is not None:
                        c.transform = compose(c.transform, p.parts[c.target[1]].local)
            out.library = sum(d.local is not None for d in p.parts)
            out.parts = sum(r.bodies > 0 for r in parts)
            out.parts_with_features = sum(r.tree for r in parts)
            # the assemblies, level by level: one only links files that are there already
            level: list[int] = []
            for a in p.assemblies:
                level.append(1 + max((level[c.target[1]] for c in a.children if c.target[0] == "assembly"), default=0))
            writer = Writer(p, folder, runner, parts, options)
            full = [False] * len(p.assemblies)
            for l in range(1, max(level) + 1):
                now = [i for i in range(len(level)) if level[i] == l]
                for i, d in zip(now, list(pool.map(lambda i: writer.write(i, full), now))):
                    full[i] = d.written
                    out.assemblies += d.written
                    out.joints += d.joints
                    out.patterns += d.patterns
                    out.patterns_taken += d.patterns_taken
                    out.notes.extend(d.notes)
                say(f"assemblies: {out.assemblies} of {len(p.assemblies)}")
        if not full[-1]:
            raise ValueError(": ".join(out.notes[-1]) if out.notes else "the top assembly wasn't written")
        out.top = os.path.join(folder, p.assemblies[-1].doc.out)
        say("comparing with SolidWorks")
        writer.compare(runner.run(out.top, [{"command": "component.list", "params": {}}])[0], full, out)
    finally:   # (a file an ended part process left open may stay)
        shutil.rmtree(tmp, ignore_errors=True)
    return out


def command(a) -> int:
    """`python -m sw2sc linked`: 0 when every part is where SolidWorks has it, 2 when not."""
    cli = verify.find_cli()
    if not cli:
        print("solidcraft-cli not found: install SolidCraft, or set SOLIDCRAFT_CLI", file=sys.stderr)
        return 1
    source = os.path.abspath(a.assembly)
    folder = a.folder or os.path.join(os.path.dirname(source), stem(source) + " (SolidCraft)")
    jobs = a.jobs or min(8, max(2, (os.cpu_count() or 8) // 2))
    options = Options(not a.solids, max(0, a.part_time), not a.no_joints, jobs, a.overwrite)
    started = time.monotonic()

    def say(text):
        print(f"[{time.monotonic() - started:4.0f} s] {text}", file=sys.stderr, flush=True)

    try:
        out = import_assembly(source, a.parts_root or os.path.dirname(source), folder, options, cli, say)
    except (OSError, ValueError, swfile.SwFormatError) as e:
        print(f"error: {e}", file=sys.stderr)
        return 1
    report = os.path.join(folder, "import-report.json")
    try:
        with open(report, "w", encoding="utf-8") as fh:
            json.dump(out.to_json(), fh, indent=2, ensure_ascii=False)
    except OSError as e:
        print(f"{report}: {e}", file=sys.stderr)
    print(f"{out.parts} parts ({out.parts_with_features} with their features), {out.assemblies} assemblies, {out.joints} joints")
    if out.library:
        print(f"{out.library} of them SolidCraft fasteners in place of Toolbox parts")
    print(f"{out.patterns_taken} of {out.patterns} component patterns carried over")
    print(f"{out.matching} of {out.placements} placed parts are where SolidWorks has them")
    print(f"{len(out.notes)} notes in {report}")
    print(f"open: {out.top}")
    return 0 if out.matching == out.placements else 2


def _main(argv) -> int:
    """The process that converts one part: `python -m sw2sc.linked JOB.json REPLY.json`."""
    with open(argv[0], encoding="utf-8") as fh:
        job = json.load(fh)
    said = convert_part(job)
    with open(argv[1], "w", encoding="utf-8") as fh:
        json.dump(said, fh)
    return 0


if __name__ == "__main__":
    sys.exit(_main(sys.argv[1:]))
