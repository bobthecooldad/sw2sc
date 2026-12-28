"""A SolidWorks assembly as a folder of linked SolidCraft files: each part file one ``.scprt``,
each subassembly one ``.scasm`` that links its children, and the assembly itself on top, with the
tree and the names SolidWorks has. SolidCraft itself writes every link, through ``solidcraft-cli``.

``plan`` lists the files to write from the assembly's component tree; ``import_assembly`` writes
the parts, then the assemblies from the bottom up, and reads the top one back to compare where
every part sits with where SolidWorks placed it. The Rust counterpart is
``plugin/sw2sc-core/src/linked.rs``.
"""
from __future__ import annotations

import io
import itertools
import json
import os
import re
import subprocess
import tempfile
import time
import zipfile
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
from dataclasses import dataclass, field

from . import __version__, geometry, model, props, solidcraft, verify
from .swfile import SwFile

MAX_DEPTH = 32
# the most placements a link keeps with its components (SolidCraft's own limit)
MAX_PLACEMENTS = 20_000
# how far (mm, and as a rotation's entries) a placement may be off where SolidWorks has it
PLACE_TOL = 1e-3
METADATA_KEY = solidcraft.METADATA_KEY
_ATTR = re.compile(r"""(\w+)\s*=\s*(?:"([^"]*)"|'([^']*)')""")
_RAL = re.compile(r"RAL\s*(\d{4})\s*(?:-\s*)?(\S.*)?$")


# --- the files SolidWorks names ---------------------------------------------------------------

def lookup_paths(root_file: str, file: str) -> list[str]:
    """Where to look below the root assembly's folder for a file its tree names, in turn: the
    file's path below the root's folder, the saved path's ends, its bare name."""
    cut = max(root_file.rfind("\\"), root_file.rfind("/"))
    root_dir = root_file[:cut].lower().replace("/", "\\") if cut >= 0 else ""
    lower = file.lower().replace("/", "\\")
    out = []
    if root_dir and lower.startswith(root_dir + "\\"):
        out.append(file[len(root_dir) + 1:].replace("\\", "/"))
    ends = [s for s in re.split(r"[\\/]", file) if s and not s.endswith(":")]
    out += ["/".join(ends[k:]) for k in range(max(0, len(ends) - 1))]
    out.append(model.basename(file))
    return out


class Files:
    """The files below a folder, by their lower-case names."""

    def __init__(self, root: str):
        self.root = root
        self.by_name: dict[str, str] = {}
        self._index(root)

    def _index(self, folder: str) -> None:
        try:
            found = [os.path.join(folder, n) for n in os.listdir(folder)]
        except OSError:
            return
        # files before folders: of two files of one name, the one nearer the top
        for p in sorted(found, key=lambda p: (os.path.isdir(p), p)):
            if os.path.isdir(p):
                self._index(p)
            else:
                self.by_name.setdefault(os.path.basename(p).lower(), p)

    def find(self, root_file: str, saved: str) -> str | None:
        for way in lookup_paths(root_file, saved)[:-1]:
            p = os.path.join(self.root, *way.split("/"))
            if os.path.isfile(p):
                return p
        return self.by_name.get(model.basename(saved).lower())


# --- the plan ---------------------------------------------------------------------------------

@dataclass
class Doc:
    """A file to write, and what it is written from."""
    name: str
    source: str | None                  # the SolidWorks file, or None when it wasn't found
    file: str                           # its name, and the configuration placed
    configuration: str
    out: str                            # the file to write, its name alone
    solid_of: int | None = None         # of a part: the configuration whose solid the file is to hold
    undetermined: bool = False          # the part file doesn't tell which solid that is
    bounds: list | None = None          # the box SolidWorks saved for the configuration, mm
    several: bool = False               # whether the file has several configurations to choose from


@dataclass
class Child:
    target: tuple                       # ("part", i) or ("assembly", i)
    name: str                           # `bearing:3`, as SolidCraft names an occurrence
    transform: list                     # m[column][row], mm
    hidden: bool


@dataclass
class Assembly:
    doc: Doc
    children: list
    unplaced: int                       # placements that can't be linked at all


@dataclass
class Plan:
    parts: list = field(default_factory=list)
    assemblies: list = field(default_factory=list)    # each after those placed in it; top last
    notes: list = field(default_factory=list)


def note(what: str, subject: str, why: str) -> dict:
    return {"what": what, "subject": subject, "why": why}


def file_name(name: str) -> str:
    """A file name Windows, macOS and Linux all take."""
    clean = "".join("_" if c in '\\/:*?"<>|' or ord(c) < 32 or 127 <= ord(c) < 160 else c for c in name)
    short = clean.strip().rstrip(".").rstrip()[:150] or "unnamed"
    head = short.split(".")[0].rstrip().upper()
    device = head in ("CON", "PRN", "AUX", "NUL") or (
        len(head) == 4 and head[:3] in ("COM", "LPT") and head[3] in "0123456789")
    return "_" + short if device else short


class Configs:
    """What a part file says of its configurations: its own list of them, by name, and those it
    holds a solid of."""

    def __init__(self, ids: list | None = None, solids: list | None = None):
        self.ids = ids or []
        self.solids = solids or []

    @classmethod
    def of(cls, sw: SwFile) -> "Configs":
        def listed(stream, tag, name, key):
            out = []
            for m in re.finditer(rf"<{tag}\b[^>]*>", sw.xml(stream) or ""):
                a = {k: v or w for k, v, w in _ATTR.findall(m.group(0))}
                if name in a and a.get(key, "").isdigit():
                    out.append((a[name], int(a[key])))
            return out
        ids = (listed("swXmlContents/KeyWords", "Configuration", "Name", "id")
               or listed("swXmlContents/Features", "swConfiguration", "swName", "swID"))
        return cls(ids, geometry.configurations_with_solid(sw))

    def solid_for(self, name: str) -> int | None:
        """The id of the solid that is configuration `name`'s, or None where the file doesn't
        tell. By name: the id an assembly saved is the one the configuration had then."""
        if len(self.ids) <= 1 and len(self.solids) == 1:      # nothing to choose
            return self.solids[0]
        cid = next((i for n, i in self.ids if n == name), None)
        return cid if cid in self.solids else None


def plan(tree: model.Tree, find, configs) -> Plan:
    """The files an assembly becomes. `find` gives a referenced file by the path SolidWorks
    saved, `configs` what a part file says of its configurations."""
    out = Plan()
    done: dict = {}
    part_of: dict = {}
    read: dict = {}
    placed_as: dict[int, list] = {}
    opened: set = set()
    names: set = set()

    def new_name(name, hint, extension):
        base = file_name(name)
        hinted = [file_name(f"{base} [{hint}]")] if hint else []
        for n in itertools.chain([base], hinted, (f"{base} ({k})" for k in itertools.count(2))):
            f = f"{n}.{extension}"
            if f.lower() not in names:
                names.add(f.lower())
                return f

    def doc(mid, extension):
        m = tree.models[mid]
        base = model.basename(m.file_path)
        name = (base.rsplit(".", 1)[0] if "." in base else base) if m.file_path else m.name
        hint = m.configuration if extension == "scasm" else ""
        box = None
        if m.bbox and len(m.bbox) == 6:
            v = [x * 1000.0 for x in m.bbox]
            if all(abs(x) != float("inf") and x == x for x in v) and all(v[k] <= v[k + 3] for k in range(3)):
                box = v
        return Doc(name, find(m.file_path), base, m.configuration, new_name(name, hint, extension), bounds=box)

    def file_key(saved):
        return (find(saved) or saved).lower()

    # which part files are placed in several configurations, a screw's sizes
    placed: dict = {}
    for m in tree.models.values():
        if m.doc_type != "ASSEMBLY" and m.id != tree.root:
            placed.setdefault(file_key(m.file_path), set()).add(m.configuration)
    several_files = {k for k, v in placed.items() if len(v) > 1}

    def part(mid):
        m = tree.models[mid]
        key_file, source = file_key(m.file_path), find(m.file_path)
        if key_file not in read:
            read[key_file] = configs(source) if source else Configs()
        c = read[key_file]
        solid, several = c.solid_for(m.configuration), len(c.ids) > 1
        # a file of its own for each configuration whose solid is known
        split = key_file in several_files
        key = (key_file, solid if split else None)
        i = part_of.get(key)
        if i is None:
            d = doc(mid, "scprt")
            d.solid_of, d.several = solid, several
            d.undetermined = source is not None and solid is None
            if split and solid is not None:
                d.name = m.configuration if m.configuration.startswith(d.name) else f"{d.name} [{m.configuration}]"
                names.discard(d.out.lower())
                d.out = new_name(d.name, "", "scprt")
            out.parts.append(d)
            i = part_of[key] = len(out.parts) - 1
        confs = placed_as.setdefault(i, [])
        if m.configuration not in confs:
            confs.append(m.configuration)
        return ("part", i)

    def add(mid, depth):
        """Plans a definition and everything placed in it. None for one that contains itself or
        lies too deep."""
        if mid in done:
            return done[mid]
        m = tree.models.get(mid)
        if m is None:
            return None
        if depth > 0 and m.doc_type != "ASSEMBLY":
            done[mid] = part(mid)
            return done[mid]
        if depth > MAX_DEPTH or mid in opened:
            return None
        opened.add(mid)
        # its name is taken before its children's, so the upper files keep the plain names
        d = doc(mid, "scasm")
        children, unplaced = [], 0
        for r in m.refs:
            name = f"{r.name}:{r.number}"
            transform = solidcraft._matrix(r.transform)
            if transform is None:
                out.notes.append(note("Not placed", f"{name} in {d.name}",
                                      "its transform is not a placement (a mirror or a scale)"))
                unplaced += 1
                continue
            target = add(r.model_ref, depth + 1)
            if target is None:
                out.notes.append(note("Not placed", f"{name} in {d.name}",
                                      "its definition is missing, or contains itself"))
                unplaced += 1
            else:
                children.append(Child(target, name, transform, r.hidden or r.suppressed))
            if r.suppressed:
                out.notes.append(note("Hidden", f"{name} in {d.name}", "suppressed in SolidWorks"))
        opened.discard(mid)
        out.assemblies.append(Assembly(d, children, unplaced))
        done[mid] = ("assembly", len(out.assemblies) - 1)
        return done[mid]

    add(tree.root, 0)
    for i, d in enumerate(out.parts):
        if d.source is None:
            out.notes.append(note("Part not found", d.name, f"{d.file} isn't in the assembly's folder or below it"))
        if len(placed_as[i]) > 1:
            out.notes.append(note("One solid for several configurations", d.name,
                                  "the part file doesn't tell which solid is each one's; placed as "
                                  + ", ".join(placed_as[i])))
    return out


def placements(p: Plan) -> int:
    """How many placements an assembly has with everything in it."""
    n: list = []
    for a in p.assemblies:
        n.append(a.unplaced + sum(1 + (n[c.target[1]] if c.target[0] == "assembly" else 0) for c in a.children))
    return n[-1] if n else 0


# --- solidcraft-cli ---------------------------------------------------------------------------

class Runner:
    """Runs `solidcraft-cli` with command scripts, its files in a folder of its own."""

    def __init__(self, cli: str, folder: str):
        self.cli, self.dir = cli, folder
        self.n = itertools.count()

    def run(self, input_file: str | None, commands: list) -> list:
        """The commands' replies, in order."""
        k = f"{os.getpid()}-{next(self.n)}"
        script, reply = os.path.join(self.dir, f"{k}.json"), os.path.join(self.dir, f"{k}-reply.json")
        with open(script, "w", encoding="utf-8") as f:
            json.dump(commands, f)
        args = [self.cli, "run", script] + (["--in", input_file] if input_file else [])
        args += ["--results", "--allow-errors", "--quiet", "--validation", "off", "--json-out", reply]
        try:
            r = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True)
        except OSError as e:
            raise RuntimeError(f"solidcraft-cli: {e}") from e
        try:
            with open(reply, encoding="utf-8") as f:
                got = json.load(f)
        except (OSError, ValueError):
            got = None
        for p in (script, reply):
            if os.path.exists(p):
                os.remove(p)
        replies = got if isinstance(got, list) else (got or {}).get("results") or []
        if r.returncode or len(replies) != len(commands):
            said = r.stderr.decode("utf-8", "replace").splitlines()
            line = next((s for s in said if "error" in s), said[-1] if said else "no reply")
            raise RuntimeError(line[:400])
        return replies


# --- parts ------------------------------------------------------------------------------------

@dataclass
class PartDone:
    bodies: int = 0                 # how many bodies the file shows
    unsure: bool = False            # its solid may not be that of the configuration placed
    tree: bool = False              # whether its feature tree is in it
    colour: str | None = None
    notes: list = field(default_factory=list)


def colour_of(component: dict) -> str | None:
    """The colour a part without a solid stands for, where its name or description names a RAL
    colour."""
    texts = (component.get("name"), (component.get("properties") or {}).get("Benennung"),
             (component.get("metadata") or {}).get("description"))
    for t in texts:
        m = _RAL.search(t.strip()) if isinstance(t, str) else None
        if m:
            return f"RAL {m[1]} {m[2].strip()}" if m[2] else f"RAL {m[1]}"
    return None


def convert_part(sw: SwFile, name: str, source_file: str, features: bool):
    """(design, report): one part's design, as its saved solid alone or with its feature tree."""
    rep = solidcraft.Report(source=source_file)
    design, why = solidcraft.solid_design(sw, name, source_file, rep)
    if design is None:
        partial = solidcraft.sketches_without_solid(name, source_file, sw, rep) if features else None
        if partial is None:
            raise RuntimeError(why)
        design = partial
    elif features:
        design = solidcraft._feature_tree(design, sw.path, name, rep, sw)
    bodies: list = []
    cli = verify.find_cli()
    if cli:
        with tempfile.TemporaryDirectory(prefix="sw2sc-bodies-") as tmp:
            path = os.path.join(tmp, "part.solidcraft")
            with open(path, "w", encoding="utf-8") as f:
                json.dump(design, f)
            bodies = (verify.evaluate(cli, path) or {}).get("bodies") or []
    props.apply(sw, design, bodies, METADATA_KEY)
    return design, rep


def as_part_file(design: dict) -> dict:
    """A converted part as a part file has it: its features, properties and colours in the
    design itself, not in a component of it."""
    component = design["components"][0] if design.get("components") else {}
    for f in design.get("features", []):
        f.pop("component", None)
    design["components"], design["occurrences"] = [], []
    meta = design.setdefault("metadata", {})
    for k, v in (component.get("metadata") or {}).items():
        if isinstance(meta.get(k), dict) and isinstance(v, dict):
            meta[k].update(v)
        else:
            meta[k] = v
    if isinstance(component.get("properties"), dict):
        meta.setdefault(METADATA_KEY, {})["properties"] = component["properties"]
    return design


def bounds_of(bodies) -> list | None:
    """The box around the bodies of `document.inspect`'s reply: lower corner, then upper."""
    out = None
    for b in bodies or []:
        try:
            one = [float(b["bbox"][end][k]) for end in ("min", "max") for k in range(3)]
        except (KeyError, IndexError, TypeError, ValueError):
            return None
        out = one if out is None else [min(a, v) if k < 3 else max(a, v)
                                       for k, (a, v) in enumerate(zip(out, one))]
    return out


def fits(have: list, want: list) -> bool:
    """Whether a solid's box agrees with the one SolidWorks saved, side by side."""
    size = max([0.0] + [want[k + 3] - want[k] for k in range(3)])
    tolerance = 0.3 + 0.02 * size
    return all(abs(h - w) <= tolerance for h, w in zip(have, want))


def _spans(b: list) -> str:
    return "from ({:.1f}, {:.1f}, {:.1f}) to ({:.1f}, {:.1f}, {:.1f}) mm".format(*b)


def refusal(timeline) -> str | None:
    """The first error in the timeline of `document.inspect`'s reply."""
    if not isinstance(timeline, list):
        return None
    return next((f["error"][:400] for f in timeline if isinstance(f.get("error"), str)), None)


def write_part(doc: Doc, folder: str, features: bool, cli: str, work: str) -> PartDone:
    done = PartDone()
    if not doc.source:
        return done
    own = False
    sw = None
    try:
        sw = SwFile(doc.source)
        own = doc.solid_of is not None and geometry.keep_configuration(sw, doc.solid_of)
        if doc.undetermined:
            done.unsure = True
            done.notes.append(note("Configuration's solid not determined", doc.name,
                                   f"the part file doesn't tell which of its solids is {doc.configuration}, "
                                   "the configuration placed; its first is used"))
        design, rep = convert_part(sw, doc.name, doc.file, features)
    except Exception as e:  # noqa: BLE001 - one part must not stop the others
        if sw is not None:
            # a colour, placed as a part without a solid: the finish of what it is placed in
            one = {"components": [{"id": 1, "name": doc.name}], "metadata": {}}
            props.apply(sw, one, [], METADATA_KEY)
            done.colour = colour_of(one["components"][0])
        if done.colour is None:
            done.notes.append(note("Part without geometry", doc.name, str(e)))
        return done
    tree = str(rep.stats.get("feature_tree", ""))
    done.tree = tree.startswith("rebuilt")
    design = as_part_file(design)
    if own:
        design["metadata"][METADATA_KEY]["configuration"] = doc.configuration
    left = rep.stats.get("faces_left_out", 0)
    if left:
        done.notes.append(note("Faces left out of the solid", doc.name, f"{left} faces left out; the body will be open"))
    if tree.startswith("read; kept the imported solid"):
        done.notes.append(note("Feature tree read but not used", doc.name, tree))
    runner = Runner(cli, work)
    path = os.path.join(work, f"part-{os.getpid()}-{time.monotonic_ns()}.solidcraft")
    try:
        with open(path, "w", encoding="utf-8") as f:
            json.dump(design, f)
        r = runner.run(path, [
            {"command": "document.inspect", "params": {"measure": True, "bodies": True, "sketch_counts": False, "history": False}},
            {"command": "file.save_as", "params": {"path": os.path.join(folder, doc.out), "overwrite": True}}])
    except (OSError, ValueError, RuntimeError) as e:
        done.notes.append(note("Part not written", doc.name, str(e)))
        return done
    finally:
        if os.path.exists(path):
            os.remove(path)
    done.bodies = len(r[0].get("bodies") or [])
    # SolidCraft can refuse a solid and still save the file, empty or short of a body
    refused = refusal(r[0].get("timeline"))
    if not done.bodies or refused:
        done.unsure = True
        done.notes.append(note("Part SolidCraft couldn't build", doc.name, refused or "it shows no body"))
    # the solid against the box SolidWorks saved for the configuration, where the file has
    # several to mix up
    have = bounds_of(r[0].get("bodies"))
    if doc.several and doc.bounds and have and not fits(have, doc.bounds):
        done.unsure = True
        done.notes.append(note("Not the size SolidWorks saved", doc.name,
                               f"its solid runs {_spans(have)}, SolidWorks' box for {doc.configuration} {_spans(doc.bounds)}"))
    return done


# --- assemblies -------------------------------------------------------------------------------

def apart(a, b) -> float:
    """The largest difference between two placements' numbers."""
    try:
        x, y = [v for c in a for v in c], [v for c in b for v in c]
        return max(abs(p - q) for p, q in zip(x, y)) if len(x) == len(y) == 16 else float("inf")
    except TypeError:
        return float("inf")


def row_major(m: list) -> list:
    """m[column][row] as the twelve numbers `component.insert_design` takes, row by row."""
    return [m[c][r] for r in range(3) for c in range(4)]


def matched(wanted: list, found: list) -> list:
    """Which of the placements SolidCraft has is each of the plan's: one of the same part at the
    same place, each taken once. (Not by its name: inside a subassembly SolidCraft numbers the
    placements anew.) Both are [(component name, transform)]."""
    free = [True] * len(found)

    def named(have, want):
        rest = have[len(want):]
        return have == want or (have.startswith(want) and rest.startswith(" (") and rest.endswith(")"))

    out = []
    for name, at in wanted:
        i = next((i for i, (n, t) in enumerate(found)
                  if free[i] and named(n, name) and apart(t, at) < PLACE_TOL), None)
        if i is not None:
            free[i] = False
        out.append(i)
    return out


class _NoFiles:
    def find(self, *_args):
        return None


def joints_of(source: str, cli: str, part) -> tuple[list, list, set, list]:
    """An assembly's mates as joints between its own placements, by their names:
    (joints, params, the placements the joints let move, mates left out)."""
    from . import assembly_mates, mates
    from .assembly_eval import Evaluator
    saved = mates.read(SwFile(source))
    if not saved:
        return [], [], set(), []
    design, _rep = solidcraft.convert(source, with_geometry=False, index=_NoFiles())
    # a stand-in for each part's solid: what the check puts its cubes on
    nid, feats, part_files, model_paths = design["next_id"], [], {}, {}
    for c in design["components"]:
        info = c.get("metadata", {}).get(METADATA_KEY, {})
        if info.get("document_type") == "ASSEMBLY":
            continue
        feats.append({"id": nid, "name": c["name"], "suppressed": False, "component": c["id"], "type": "import"})
        nid += 1
        found = part(info.get("source_file", ""))
        if found:
            part_files[c["id"]] = (found, c["name"])
            model_paths[c["id"]] = info.get("source_file", "")
    design["features"], design["next_id"] = feats, nid
    ev = Evaluator(cli)
    try:
        _count, left_out = assembly_mates.add_joints(saved, design, ev, part_files, model_paths, frames=True)
    finally:
        ev.close()
    top = [o for o in design["occurrences"] if o["parent"] == 0]
    names = {o["id"]: o["name"] for o in top}
    loose = {o["name"] for o in top if not o.get("grounded")}
    joints = []
    for j in (design.get("assembly") or {}).get("joints", []):
        j = dict(j)
        for side in ("a", "b"):
            oid = j[side].get("occurrence") or 0
            j[side] = dict(j[side], occurrence=names.get(oid) if oid else 0)
        joints.append(j)
    return joints, design.get("params", []), loose, left_out


def read_container(data: bytes):
    """(zip entries or None for bare JSON, the design)."""
    if data[:1] == b"{":
        return None, json.loads(data)
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        entries = [(i.filename, z.read(i)) for i in z.infolist()]
    return entries, json.loads(dict(entries)["document.json"])


def write_container(entries, design: dict) -> bytes:
    """The file with the design as it is now, its other entries as read."""
    doc = json.dumps(design, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    if entries is None:
        return doc
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as z:
        for name, data in entries:
            info = zipfile.ZipInfo(name)        # 1980-01-01: the same design gives the same file
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, doc if name == "document.json" else data)
    return out.getvalue()


class Writer:
    def __init__(self, p: Plan, folder: str, runner: Runner | None, parts: list, joints: bool):
        self.plan, self.folder, self.runner, self.parts, self.joints = p, folder, runner, parts, joints

    def out(self, target) -> str:
        kind, i = target
        return self.plan.parts[i].out if kind == "part" else self.plan.assemblies[i].doc.out

    def name(self, target) -> str:
        """What SolidCraft calls the component it links the target's file as."""
        return self.out(target).rsplit(".", 1)[0]

    def placed(self, a: Assembly, full: list) -> list:
        """The children an assembly file links: those with a file and something in it."""
        return [c for c in a.children
                if (self.parts[c.target[1]].bodies > 0 if c.target[0] == "part" else full[c.target[1]])]

    def source_of(self, a: Assembly, saved: str) -> str | None:
        """The file of a part placed in the assembly, by the path SolidWorks saved. None where
        parts of that name come from different files."""
        wanted = model.basename(saved).lower()
        docs = [self.plan.parts[c.target[1]] for c in a.children if c.target[0] == "part"]
        found = {d.source for d in docs if d.source and model.basename(d.file).lower() == wanted}
        return found.pop() if len(found) == 1 else None

    def write(self, index: int, full: list) -> tuple[bool, int, list]:
        """(written, joints, notes) of one assembly file."""
        a = self.plan.assemblies[index]
        notes: list = []
        children = self.placed(a, full)
        if not children:
            return False, 0, [note("Assembly left out", a.doc.name, "nothing placed in it has geometry")]
        path = os.path.join(self.folder, a.doc.out)
        seen: set = set()
        steps = []
        for c in children:
            p = {"path": os.path.join(self.folder, self.out(c.target)), "matrix": row_major(c.transform),
                 "tolerance": 1e-6}
            if c.target[0] == "assembly":
                p["structure"] = True
            if c.target in seen:
                p["reuse"] = True
            seen.add(c.target)
            steps.append({"command": "component.insert_design", "params": p})
        steps.append({"command": "file.save_as", "params": {"path": path, "linked_bodies": False, "overwrite": True}})
        try:
            replies = self.runner.run(None, steps)
        except (OSError, RuntimeError) as e:
            return False, 0, [note("Assembly not written", a.doc.name, str(e))]
        ids = [r.get("occurrence") or 0 for r in replies[:len(children)]]
        joints = ([], [], set(), [])
        if self.joints and a.doc.source:
            try:
                joints = joints_of(a.doc.source, self.runner.cli, lambda f: self.source_of(a, f))
            except (OSError, ValueError, KeyError, TypeError, OverflowError) as e:
                notes.append(note("Joints left out", a.doc.name, f"the mates weren't converted ({type(e).__name__}: {e})"))
        for m, why in joints[3]:
            notes.append(note("Mate left out", f"{m} in {a.doc.name}", why))
        count = 0
        # the joints only where every part stays: SolidCraft solves them as it opens the file
        for with_joints in (True, False):
            if with_joints and not joints[0]:
                continue
            try:
                n = self.finish(a, path, children, ids, full, joints if with_joints else None)
            except (OSError, ValueError, KeyError, zipfile.BadZipFile) as e:
                return False, 0, notes + [note("Assembly not written", a.doc.name, str(e))]
            if with_joints and not self.stays(path, children, ids):
                notes.append(note("Joints left out", a.doc.name,
                                  f"with its {n} joints a part moves from where SolidWorks placed it"))
            else:
                count = n
                break
        return True, count, notes

    def stays(self, path: str, children: list, ids: list) -> bool:
        """Whether the saved file opens with each of its placements where it belongs."""
        try:
            r = self.runner.run(path, [{"command": "component.list", "params": {}}])
            top = {o["id"]: o["transform"] for o in r[0]["components"][0].get("children", [])}
        except (OSError, RuntimeError, KeyError, IndexError):
            return False
        return all(i in top and apart(top[i], c.transform) < PLACE_TOL for c, i in zip(children, ids))

    def finish(self, a: Assembly, path: str, children: list, ids: list, full: list, joints) -> int:
        """Writes into the saved file what its commands don't: the placements' names, which are
        held, what is hidden, the assembly's properties and its joints. Returns how many."""
        with open(path, "rb") as f:
            entries, d = read_container(f.read())
        names = {i: c.name for c, i in zip(children, ids)}
        id_of = {c.name: i for c, i in zip(children, ids)}
        hidden: list = []
        self.below(d, 0, a, ids, full, [], names, hidden)
        for o in d.get("occurrences", []):
            name = names.get(o.get("id"))
            if name is None:
                continue
            if not o.get("parent"):
                o["grounded"] = not (joints is not None and name in joints[2])
            o["name"] = name
        visibility = d.get("visibility") or {}
        if hidden:
            visibility["hidden_occurrences"] = hidden
        else:
            visibility.pop("hidden_occurrences", None)
        if visibility:
            d["visibility"] = visibility
        else:
            d.pop("visibility", None)
        self.properties(a, d)
        count = 0
        if joints is not None:
            nid = d.get("next_id", 1)
            listed = []
            for one in joints[0]:
                sides = []
                for side in ("a", "b"):
                    occ = one[side].get("occurrence")
                    sides.append(id_of.get(occ) if isinstance(occ, str) else occ)
                if any(s is None for s in sides):
                    continue
                one = dict(one, a=dict(one["a"], occurrence=sides[0]), b=dict(one["b"], occurrence=sides[1]), id=nid)
                # where the parts are now is where the file opens: without these a joint opens
                # at nought, and swings its part
                one["base_values"] = one["captured"] = one.get("values")
                nid += 1
                listed.append(one)
            count = len(listed)
            d["next_id"] = nid
            d["assembly"] = {"joints": listed, "rigid_groups": (d.get("assembly") or {}).get("rigid_groups", [])}
            d["params"] = list(d.get("params", [])) + list(joints[1])
        with open(path, "wb") as f:
            f.write(write_container(entries, d))
        return count

    def below(self, d: dict, component: int, a: Assembly, ids: list, full: list, at: list,
              names: dict, hidden: list) -> None:
        """The names SolidWorks gives the placements below `component`, which holds `a`'s
        children, and the whole path of each hidden one. `ids`: their occurrences, where known."""
        children = self.placed(a, full)
        inside = [o for o in d.get("occurrences", []) if (o.get("parent") or 0) == component]
        if not ids:
            title = {c["id"]: c.get("name", "") for c in d.get("components", [])}
            have = [(title.get(o.get("component"), ""), o.get("transform")) for o in inside]
            want = [(self.name(c.target), c.transform) for c in children]
            found = [None if i is None else inside[i] for i in matched(want, have)]
        else:
            found = [next((o for o in inside if o.get("id") == i), None) for i in ids]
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
                sw = SwFile(a.doc.source)
            except (OSError, ValueError):
                sw = None
            if sw is not None:
                one = {"components": [{"id": 1, "metadata": {METADATA_KEY: {}}}], "metadata": {}}
                props.apply(sw, one, [], METADATA_KEY)
                meta.update(one.get("metadata", {}))
                if isinstance(one["components"][0].get("properties"), dict):
                    meta[METADATA_KEY]["properties"] = one["components"][0]["properties"]
        colours = sorted({self.parts[c.target[1]].colour for c in a.children
                          if c.target[0] == "part" and self.parts[c.target[1]].colour})
        if colours:
            meta["finish"] = ", ".join(colours)
        d["metadata"] = meta
        d["name"] = a.doc.name

    def compare(self, listing: dict, full: list, out: dict) -> None:
        """Compares the top assembly as SolidCraft opens it with the plan: every part's
        placement, at every depth, and its bodies."""
        comps = {c["id"]: c for c in listing.get("components", [])}
        self._compare(comps, 0, len(self.plan.assemblies) - 1, "", full, out)

    def _compare(self, comps: dict, component: int, assembly: int, at: str, full: list, out: dict) -> None:
        a = self.plan.assemblies[assembly]
        inside = comps.get(component, {}).get("children") or []
        children = self.placed(a, full)

        def part_of(o):
            return comps.get(o.get("component")) or {}

        have = [(part_of(o).get("name", ""), o.get("transform")) for o in inside]
        want = [(self.name(c.target), c.transform) for c in children]
        found_of = {id(c): (None if i is None else inside[i]) for c, i in zip(children, matched(want, have))}
        # SolidWorks places these too: they stay in the count, as not matching
        out["placements"] += a.unplaced
        for c in a.children:
            linked, found = id(c) in found_of, found_of.get(id(c))
            path = f"{at}{c.name}"

            def say(why):
                out["notes"].append(note("Not as SolidWorks has it", path, why))

            kind, i = c.target
            if kind == "part":
                part = self.parts[i]
                # a part that only names a colour has no solid in SolidWorks either
                if not part.bodies and part.colour:
                    continue
                bodies = len((part_of(found).get("bodies") if found else None) or [])
                if not part.bodies:
                    say("left out: it has no body")
                elif found is None:
                    say("not at its place")
                elif bodies != part.bodies:
                    say(f"{bodies} of its {part.bodies} bodies")
                elif part.unsure:
                    say("its solid may not be the one SolidWorks shows")
                else:
                    out["matching"] += 1
                out["placements"] += 1
            else:
                if found is None:
                    say("not at its place" if linked else "left out")
                self._compare(comps, found.get("component", -1) if found else -1, i, f"{path}/", full, out)


def import_assembly(source: str, folder: str, parts_root: str | None = None, features: bool = False,
                    joints: bool = True, jobs: int = 4, overwrite: bool = False, say=lambda s: None) -> dict:
    """Imports `source` (a .sldasm) into `folder`, its parts looked for below `parts_root`
    (default: the assembly's folder). Returns the report."""
    cli = verify.find_cli()
    if not cli:
        raise RuntimeError("solidcraft-cli not found: install SolidCraft, or set SOLIDCRAFT_CLI")
    source = os.path.abspath(source)
    tree = model.load(source).tree
    if tree is None:
        raise RuntimeError("the assembly has no component tree")
    files = Files(os.path.abspath(parts_root or os.path.dirname(source)))
    root_file = tree.models[tree.root].file_path if tree.root in tree.models else ""

    def configs(path):
        try:
            return Configs.of(SwFile(path))
        except Exception:  # noqa: BLE001 - an unreadable part is reported when it is written
            return Configs()

    p = plan(tree, lambda f: files.find(root_file, f), configs)
    if not p.assemblies:
        raise RuntimeError("the assembly has nothing in it")
    p.assemblies[-1].doc.source = source        # the file asked for, under the name it has now
    if placements(p) > MAX_PLACEMENTS:
        raise RuntimeError(f"more than {MAX_PLACEMENTS} placements: SolidCraft doesn't take a link that large")
    folder = os.path.abspath(folder)
    os.makedirs(folder, exist_ok=True)
    if not overwrite and os.listdir(folder):
        raise RuntimeError(f"{folder} isn't empty: choose a new folder, or --overwrite")
    out = {"top": None, "parts": 0, "parts_with_features": 0, "assemblies": 0, "joints": 0,
           "placements": 0, "matching": 0, "notes": p.notes}
    say(f"{len(p.parts)} parts, {len(p.assemblies)} assemblies")
    with tempfile.TemporaryDirectory(prefix="sw2sc-linked-") as work:
        jobs = max(1, jobs)
        n = len(p.parts)
        args = (p.parts, [folder] * n, [features] * n, [cli] * n, [work] * n)
        parts = []
        # processes, not threads: the rebuild search keeps state of its own
        with ProcessPoolExecutor(jobs) if jobs > 1 else ThreadPoolExecutor(1) as pool:
            for k, done in enumerate(pool.map(write_part, *args), 1):
                parts.append(done)
                if k % 10 == 0 or k == n:
                    say(f"parts: {k} of {n}")
        for done in parts:
            out["notes"] += done.notes
        out["parts"] = sum(d.bodies > 0 for d in parts)
        out["parts_with_features"] = sum(d.tree for d in parts)

        # the assemblies, level by level: one only links files that are there already
        level = []
        for a in p.assemblies:
            level.append(1 + max([level[c.target[1]] for c in a.children if c.target[0] == "assembly"], default=0))
        writer = Writer(p, folder, Runner(cli, work), parts, joints)
        full = [False] * len(p.assemblies)
        for at in range(1, max(level) + 1):
            now = [i for i, v in enumerate(level) if v == at]
            with ThreadPoolExecutor(jobs) as pool:
                done = list(pool.map(lambda i: writer.write(i, full), now))
            for i, (written, count, notes) in zip(now, done):
                full[i] = written
                out["assemblies"] += written
                out["joints"] += count
                out["notes"] += notes
            say(f"assemblies: {out['assemblies']} of {len(p.assemblies)}")
        if not full[-1]:
            last = out["notes"][-1] if out["notes"] else None
            raise RuntimeError(f"{last['what']}: {last['subject']} ({last['why']})" if last
                               else "the top assembly wasn't written")
        top = os.path.join(folder, p.assemblies[-1].doc.out)
        out["top"] = p.assemblies[-1].doc.out
        say("comparing with SolidWorks")
        listing = writer.runner.run(top, [{"command": "component.list", "params": {}}])
        writer.compare(listing[0], full, out)
    return out
