"""Build a SolidCraft design (JSON) from a SolidWorks document.

Mapping (SolidCraft schema read from the open-source SolidCraft repository,
crates/doc):

* the opened assembly             -> the design root (component 0)
* each part/subassembly definition -> a component (shared by all its placements)
* each placed instance             -> an occurrence, in the component it sits in,
                                      transform converted from metres to mm
* suppressed / hidden instances    -> kept, listed in visibility.hidden_occurrences
* custom properties                -> component metadata (well-known keys) and
                                      properties (everything else)
* feature tree, configuration, material, source path
                                   -> component metadata under METADATA_KEY
* a part file                      -> one component placed once at the origin

Each part's solids come from its embedded Parasolid data, written as STEP text into an
Import feature in the part's component (see geometry.py).
"""
from __future__ import annotations

import json
import ntpath
import math
import os
from dataclasses import dataclass, field

from . import __version__, geometry, model
from .swfile import SwFile
from .visibility import hide_sketches

FORMAT = "solidcraft/28"  # components with metadata/properties need format 28+
METADATA_KEY = "io.sw2sc.solidworks"
MAX_TEXT = 4096
MAX_VALUE_BYTES = 60 * 1024
MAX_DEPTH = 64
MAX_OCCURRENCES = 200_000

# SolidWorks custom property name (lower-case) -> SolidCraft well-known key.
WELL_KNOWN = {
    "description": "description",
    "partno": "part_number", "part number": "part_number", "partnumber": "part_number",
    "part_number": "part_number", "number": "part_number",
    "revision": "revision", "rev": "revision",
    "author": "author", "drawnby": "author", "drawn by": "author",
    "company": "organization", "companyname": "organization",
    "project": "project",
}


@dataclass
class Report:
    source: str
    warnings: list[str] = field(default_factory=list)
    stats: dict[str, int] = field(default_factory=dict)
    # component id -> the SolidWorks file it was read from (parts and subassemblies)
    component_files: dict[int, str] = field(default_factory=dict)
    # component id -> the path SolidWorks saved for its file
    model_paths: dict[int, str] = field(default_factory=dict)

    def warn(self, msg: str) -> None:
        if msg not in self.warnings:
            self.warnings.append(msg)


class FileIndex:
    """Resolve saved paths within the indexed tree, preserving duplicate names."""

    def __init__(self, root_dir: str, limit: int = 20000):
        self.root = os.path.abspath(root_dir)
        self.by_name: dict[str, list[str]] = {}
        self.by_path: dict[str, str] = {}
        n = 0
        for d, _dirs, files in os.walk(self.root):
            for f in files:
                if f.lower().endswith((".sldprt", ".sldasm")):
                    path = os.path.join(d, f)
                    self.by_name.setdefault(f.lower(), []).append(path)
                    self.by_path[os.path.normcase(os.path.abspath(path))] = path
                    n += 1
            if n > limit:
                break

    def find(self, sw_path: str, near: str | None = None) -> str | None:
        """Try the saved relative path and path suffixes before an unambiguous name."""
        if not sw_path:
            return None
        if ntpath.isabs(sw_path):
            direct = self.by_path.get(os.path.normcase(os.path.abspath(sw_path)))
            if direct:
                return direct
        base = os.path.abspath(near or self.root)
        saved = ntpath.normpath(sw_path)
        base_saved = ntpath.normcase(ntpath.normpath(base)).rstrip("\\")
        saved_normal = ntpath.normcase(saved)
        candidates = []
        if saved_normal.startswith(base_saved + "\\"):
            candidates.append(saved[len(base_saved) + 1:].split("\\"))
        _drive, tail = ntpath.splitdrive(saved)
        parts = [p for p in tail.replace("/", "\\").split("\\") if p and p not in (".", "..")]
        candidates.extend(parts[k:] for k in range(max(0, len(parts) - 1)))
        for components in candidates:
            if any(p in (".", "..") for p in components):
                continue
            key = os.path.normcase(os.path.abspath(os.path.join(base, *components)))
            if key in self.by_path:
                return self.by_path[key]
        # A bare name elsewhere in the indexed tree is usable only if unique.
        found = self.by_name.get(model.basename(sw_path).lower(), [])
        return found[0] if len(found) == 1 else None


def _text(v: str) -> str:
    v = "".join(ch for ch in v if ch >= " " or ch == "\t").strip()
    return v.encode("utf-8")[:MAX_TEXT].decode("utf-8", "ignore")


def _split_props(custom: dict[str, str]) -> tuple[dict, dict]:
    meta, free = {}, {}
    for k, v in custom.items():
        v = _text(v.strip('"').strip("“”"))
        if not v:
            continue
        key = WELL_KNOWN.get(k.strip().lower())
        if key and key not in meta:
            meta[key] = v
        else:
            free[_text(k)[:128] or "property"] = v
    return meta, free


def _source_meta(doc: model.SwDocument | None, sw_path: str, config: str, rep: Report) -> dict:
    info: dict = {"source_file": model.basename(sw_path) if sw_path else "", "configuration": config}
    if doc is None:
        return info
    info["solidworks_version"] = doc.sw_version
    info["container"] = doc.container
    if doc.material:
        info["material"] = doc.material
    if doc.configurations:
        info["configurations"] = doc.configurations[:256]
    feats = [{"id": f.id, "name": f.name, "type": f.type,
              **({"consumes": f.consumes} if f.consumes else {}),
              **({"dimensions": f.dimensions} if f.dimensions else {})} for f in doc.features]
    while feats and len(json.dumps(feats)) > MAX_VALUE_BYTES:
        feats = feats[: len(feats) * 3 // 4]
        rep.warn(f"{doc.name}: feature tree truncated to {len(feats)} entries (metadata size limit)")
    if feats:
        info["features"] = feats
    return info


def _matrix(t: list[float]) -> list[list[float]] | None:
    """Convert a rigid placement from metres to millimetres, or reject it."""
    if not t:
        return [[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]]
    if len(t) != 16 or not all(math.isfinite(v) for v in t) or any(abs(v) > 1e6 for v in t[12:15]):
        return None
    ax = [t[4 * c:4 * c + 3] for c in range(3)]
    dot = lambda a, b: sum(x * y for x, y in zip(a, b))
    cross = lambda a, b: [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
    # Correct small numerical drift only. A reflection or scale cannot be represented
    # by an occurrence rotation and must not be silently changed into one.
    if (any(abs(dot(a, a) - 1.0) > 1e-4 for a in ax)
            or any(abs(dot(ax[i], ax[j])) > 1e-4 for i, j in ((0, 1), (0, 2), (1, 2)))
            or dot(cross(ax[0], ax[1]), ax[2]) <= 0):
        return None
    x = [v / math.sqrt(dot(ax[0], ax[0])) for v in ax[0]]
    d = dot(x, ax[1])
    y0 = [b - d * a for a, b in zip(x, ax[1])]
    y = [v / math.sqrt(dot(y0, y0)) for v in y0]
    z = cross(x, y)
    return [x + [0.0], y + [0.0], z + [0.0], [v * 1000.0 for v in t[12:15]] + [1.0]]


def convert(path: str, search_dir: str | None = None, with_geometry: bool = True,
            link_for=None, index: "FileIndex | None" = None, feature_tree: bool = True) -> tuple[dict, Report]:
    """Convert one SolidWorks file to a SolidCraft design.

    link_for(file_path) may return (path relative to the new design, SHA-256 of that design
    file, its STEP text) for a part or a subassembly: the component then links to that design
    file instead of owning a private copy. A linked subassembly is one component, as
    SolidCraft's Insert Design makes it; its own structure lives in the linked design."""
    rep = Report(source=path)
    top = model.load(path)
    for w in top.warnings:
        rep.warn(f"{top.name}: {w}")
    here = os.path.dirname(os.path.abspath(path))
    index = index or FileIndex(search_dir or here)
    loaded: dict[tuple[str, str], model.SwDocument | None] = {}

    def doc_for(sw_path: str) -> model.SwDocument | None:
        found = index.find(sw_path, here)
        key = (("path", os.path.normcase(os.path.abspath(found))) if found else
               ("missing", ntpath.normcase(ntpath.normpath(sw_path))))
        if key not in loaded:
            loaded[key] = None
            if found is None:
                rep.warn(f"referenced file is missing or ambiguous: {model.basename(sw_path)} "
                         "(structure kept; its properties and feature tree are missing)")
            else:
                try:
                    loaded[key] = model.load(found)
                except Exception as e:  # hostile/corrupt input must not stop the whole run
                    rep.warn(f"{model.basename(sw_path)}: unreadable ({e})")
        return loaded[key]

    next_id = 1

    def nid() -> int:
        nonlocal next_id
        next_id += 1
        return next_id - 1

    design: dict = {
        "format": FORMAT,
        "name": top.name,
        "units": "mm",
        "params": [],
        "features": [],
        "components": [],
        "occurrences": [],
    }
    meta, free = _split_props(top.properties)
    design_meta = dict(meta)
    design_meta[METADATA_KEY] = {"converter": f"sw2sc {__version__}",
                                 **_source_meta(top, top.path, top.configurations[0] if top.configurations else "", rep)}
    if free:
        design_meta[METADATA_KEY]["properties"] = free
    design["metadata"] = design_meta

    hidden_paths: list[list[int]] = []

    if top.tree is None:
        # A part (or an assembly without a tree): one component placed at the origin.
        cid = nid()
        comp = {"id": cid, "name": top.name, "parent": 0}
        if meta:
            comp["metadata"] = dict(meta)
        if free:
            comp["properties"] = free
        comp.setdefault("metadata", {})[METADATA_KEY] = _source_meta(top, top.path, "", rep)
        design["components"].append(comp)
        part_files = {cid: (top.path, top.name)}
        design["occurrences"].append({"id": nid(), "component": cid, "parent": 0, "name": f"{top.name}:1",
                                      "transform": _matrix([]), "grounded": True})
        rep.stats.update(components=1, occurrences=1, features_listed=len(top.features))
    else:
        tree = top.tree
        part_files: dict[int, tuple[str, str]] = {}
        linked_asm: set[str] = set()  # subassembly models made into links (not expanded)
        comp_of: dict[str, int] = {tree.root: 0}
        components: dict[int, dict] = {}
        occ_count = 0

        def component_for(mid: str, parent_comp: int) -> int:
            if mid in comp_of:
                return comp_of[mid]
            md = tree.models[mid]
            cid = nid()
            comp_of[mid] = cid
            short = os.path.splitext(model.basename(md.file_path))[0] or md.name
            comp: dict = {"id": cid, "name": short, "parent": parent_comp}
            d = doc_for(md.file_path) if md.file_path else None
            found = index.find(md.file_path, here) if md.file_path else None
            rep.model_paths[cid] = md.file_path
            if found:
                rep.component_files[cid] = found
            if found and d is not None and md.doc_type != "ASSEMBLY" and not found.lower().endswith(".sldasm"):
                part_files[cid] = (found, short)
            elif found and link_for and with_geometry and found.lower().endswith(".sldasm"):
                linked = link_for(found)
                if linked:
                    rel, sha, text = linked
                    fid = nid()
                    design["features"].append({"id": fid, "name": short, "suppressed": False, "component": cid,
                                               "type": "import", "file": rel, "step": text})
                    design.setdefault("links", {})[str(cid)] = {"path": rel, "feature": fid, "file_sha256": sha}
                    linked_asm.add(mid)
                    rep.stats["subassemblies_linked"] = rep.stats.get("subassemblies_linked", 0) + 1
            if d is not None:
                m, f = _split_props(d.properties)
                if m:
                    comp["metadata"] = m
                if f:
                    comp["properties"] = f
            src = _source_meta(d, md.file_path, md.configuration, rep)
            src["document_type"] = md.doc_type
            if md.bbox and len(md.bbox) == 6:
                src["bounding_box_mm"] = [round(v * 1000.0, 6) for v in md.bbox]
            comp.setdefault("metadata", {})[METADATA_KEY] = src
            components[cid] = comp
            return cid

        # Breadth-first so each component's parent is where it is first placed.
        queue = [(tree.root, 0, 0)]
        expanded: set[str] = set()
        # LOOP PREVENTION: cap the queue size to prevent infinite loops on cyclic assemblies
        _max_queue_size = 10000
        _queue_iteration = 0
        while queue:
            _queue_iteration += 1
            if _queue_iteration > _max_queue_size:
                rep.warn(f"assembly processing exceeded {_max_queue_size} iterations; stopping to prevent infinite loop")
                break
            mid, comp_id, depth = queue.pop(0)
            if mid in expanded:
                continue
            expanded.add(mid)
            if depth > MAX_DEPTH:
                rep.warn(f"assembly nested deeper than {MAX_DEPTH} levels; stopped there")
                continue
            md = tree.models.get(mid)
            if md is None:
                continue
            for r in md.refs:
                if r.model_ref not in tree.models:
                    rep.warn(f"{md.name}: instance {r.name}<{r.number}> points at a missing definition")
                    continue
                m = _matrix(r.transform)
                if m is None:
                    rep.warn(f"{md.name}: instance {r.name}<{r.number}> has a non-rigid or invalid transform; not placed")
                    continue
                child_comp = component_for(r.model_ref, comp_id)
                oid = nid()
                occ_count += 1
                if occ_count > MAX_OCCURRENCES:
                    raise ValueError("too many occurrences")
                design["occurrences"].append({
                    "id": oid, "component": child_comp, "parent": comp_id,
                    "name": f"{r.name}:{r.number}", "transform": m, "grounded": comp_id == 0,
                })
                if r.suppressed:
                    rep.warn(f"{md.name}: {r.name}<{r.number}> is suppressed in SolidWorks; kept hidden")
                if r.suppressed or r.hidden:
                    hidden_paths.append(("pending", comp_id, oid))  # resolved below
                if r.virtual:
                    rep.warn(f"{md.name}: {r.name}<{r.number}> is a virtual component (stored inside the assembly)")
                if r.model_ref not in linked_asm:
                    queue.append((r.model_ref, child_comp, depth + 1))
        design["components"] = [components[k] for k in sorted(components)]

        # Hidden placements: SolidCraft wants full occurrence paths from the root, one per
        # placement (a hidden instance inside a subassembly placed twice is hidden twice).
        occ_into: dict[int, list[dict]] = {}
        for o in design["occurrences"]:
            occ_into.setdefault(o["component"], []).append(o)
        memo: dict[int, list[list[int]]] = {0: [[]]}

        def paths_to(c: int, depth: int = 0) -> list[list[int]]:
            if c in memo:
                return memo[c]
            out: list[list[int]] = []
            if depth <= MAX_DEPTH:
                for o in occ_into.get(c, []):
                    for p in paths_to(o["parent"], depth + 1):
                        if len(out) >= 10000:
                            break
                        out.append(p + [o["id"]])
            memo[c] = out
            return out

        out_hidden = []
        for _tag, comp_id, oid in hidden_paths:
            for p in paths_to(comp_id)[:10000]:
                out_hidden.append(p + [oid])
        hidden_paths = out_hidden
        rep.stats.update(components=len(design["components"]), occurrences=len(design["occurrences"]),
                         hidden=len(hidden_paths), definitions_read=sum(1 for v in loaded.values() if v),
                         definitions_missing=sum(1 for v in loaded.values() if v is None))

    if with_geometry:
        g = {"parts_with_geometry": 0, "bodies": 0, "faces": 0, "approx_faces": 0, "faces_left_out": 0}
        for cid, (fpath, pname) in sorted(part_files.items()):
            linked = link_for(fpath) if link_for else None
            if linked:
                rel, sha, text = linked
                fid = nid()
                design["features"].append({"id": fid, "name": pname, "suppressed": False, "component": cid,
                                           "type": "import", "file": rel, "step": text})
                design.setdefault("links", {})[str(cid)] = {"path": rel, "feature": fid, "file_sha256": sha}
                g["parts_linked"] = g.get("parts_linked", 0) + 1
                continue
            try:
                text, gw, st = geometry.part_to_step(SwFile(fpath), pname)
            except Exception as e:  # corrupt geometry must not lose the structure
                text, gw, st = None, [f"geometry unreadable: {type(e).__name__}: {e}"], {}
            for k in ("bodies", "faces", "approx_faces", "faces_left_out"):
                g[k] += st.get(k, 0)
            if st.get("approx_faces"):
                rep.warn(f"{pname}: {st['approx_faces']} of {st['faces']} faces are close fits, not exact "
                         "(blends, offsets, swept or spun surfaces)")
            if st.get("faces_left_out"):
                rep.warn(f"{pname}: {st['faces_left_out']} faces left out; the body will be open")
            for w in gw:
                if not w.startswith("face "):
                    rep.warn(f"{pname}: {w}")
            if text:
                g["parts_with_geometry"] += 1
                design["features"].append({"id": nid(), "name": pname, "suppressed": False, "component": cid,
                                           "type": "import", "file": model.basename(fpath), "step": text})
        rep.stats.update(g)
    else:
        rep.warn("geometry not converted (--no-geometry): components hold structure and properties only")
    if hidden_paths:
        design["visibility"] = {"hidden_occurrences": hidden_paths}
    design["next_id"] = next_id
    if feature_tree and with_geometry and top.tree is None and part_files:
        partial = _sketches_without_solid(design, top.path, top.name, rep) if not design["features"] else None
        design = partial if partial is not None else _feature_tree(design, top.path, top.name, rep)
    if top.tree is not None and with_geometry:
        from . import assembly_mates, assembly_patterns, mates, verify
        from .assembly_eval import Evaluator
        try:
            sw = SwFile(path)
            saved_mates = mates.read(sw)
            keywords = sw.xml("swXmlContents/KeyWords")
            if saved_mates or assembly_patterns.read_patterns(keywords):
                cli = verify.find_cli()
                if not cli:
                    rep.warn("assembly patterns and mates kept as placements (solidcraft-cli not found to check them)")
                else:
                    ev = Evaluator(cli)
                    try:
                        patterns, left = assembly_patterns.add_patterns(keywords, saved_mates, design, ev)
                        rep.stats["component_patterns"] = len(patterns)
                        for name, why in left:
                            rep.warn(f"{name}: component pattern kept as placements ({why})")
                        model_paths = {cid: tree.models[mid].file_path for mid, cid in comp_of.items() if mid in tree.models}
                        count, skipped = assembly_mates.add_joints(saved_mates, design, ev, part_files, model_paths)
                        rep.stats["assembly_joints"] = count
                        for name, why in skipped:
                            rep.warn(f"{name}: mate not converted ({why})")
                    finally:
                        ev.close()
        except (OSError, ValueError, KeyError, TypeError, OverflowError) as e:
            rep.warn(f"{top.name}: assembly patterns or mates not converted ({type(e).__name__}: {e})")
    return design, rep


def _renumbered_features(built: dict, base: int, cid) -> list:
    """The rebuilt features, renumbered after the part's own ids and placed in its component.
    Every reference a feature makes to another feature follows the renumbering: its sketch, a
    hole's sketch, a fillet's edge names, and a mirror's or pattern's repeated features."""
    remap = {f["id"]: base + i for i, f in enumerate(built["features"])}
    feats_out = []
    for f in built["features"]:
        g = dict(f, id=remap[f["id"]])
        if "sketch" in g and isinstance(g["sketch"], int):
            g["sketch"] = remap[g["sketch"]]
        for key in ("sections", "rails"):      # a loft's profiles and guide curves
            if g.get(key):
                g[key] = [dict(x, sketch=remap[x["sketch"]]) if x.get("sketch") in remap else x for x in g[key]]
        if g.get("path_sketch") is not None:
            g["path_sketch"] = remap[g["path_sketch"]]   # a sweep's path
        if isinstance(g.get("points"), dict) and isinstance(g["points"].get("sketch"), int):
            g["points"] = dict(g["points"], sketch=remap[g["points"]["sketch"]])   # a hole's sketch
        end = (g.get("extent") or {}).get("to_ref") if isinstance(g.get("extent"), dict) else None
        if end and isinstance(end.get("sketch"), int):      # the point an extrude ends at
            g["extent"] = dict(g["extent"], to_ref=dict(end, sketch=remap[end["sketch"]]))
        if g.get("edge_names"):   # a fillet's edges are named after the features that made them
            import re as _re
            g["edge_names"] = [_re.sub(r"F(\d+):", lambda m: f"F{remap.get(int(m.group(1)), int(m.group(1)))}:", n)
                               for n in g["edge_names"]]
        if isinstance(g.get("features"), list):   # a mirror's or pattern's features are feature ids
            g["features"] = [remap.get(x, x) if isinstance(x, int) else x for x in g["features"]]
        if cid is not None:
            g["component"] = cid
        feats_out.append(g)
    return feats_out


def _sketches_without_solid(design: dict, path: str, name: str, rep: Report) -> dict | None:
    """Preserve readable sketches when no saved solid could be decoded or checked."""
    from . import design as writer, features as tree, verify
    try:
        feats = tree.read(SwFile(path))
    except Exception:  # An unreadable tree cannot supply a partial design.
        return None
    if not feats or any(f.kind not in ("sketch", "absorbed") for f in feats):
        return None
    written = []
    for f in feats:
        sk = f.sketch if f.kind == "sketch" else None
        if sk is None or sk.plane is None:
            continue
        if not any(getattr(sk, key, []) for key in
                   ("lines", "arcs", "circles", "ellipses", "conics", "splines", "spatial_lines", "spatial_points")):
            continue
        written.append(writer.sketch_feature(sk, len(written) + 1, True))
    if not written:
        return None
    built = writer.design_tail(name, feats, written, len(written) + 1)
    summary = verify.tree_summary(feats)
    names = {f["name"] for f in written}
    for item in summary:
        if item["kind"] == "sketch" and item["name"] not in names:
            item.update(status="tbd", why="no readable sketch curves or plane")
    cid = design["components"][0]["id"]
    base = design["next_id"]
    features = _renumbered_features(built, base, cid)
    result = dict(design, format=built["format"], params=list(design.get("params", [])) + built["params"],
                  features=features, next_id=base + len(features))
    hide_sketches(result, feats)
    result["metadata"][METADATA_KEY]["feature_tree"] = summary
    rep.warn(f"{name}: only decoded sketches were delivered; no saved solid could be checked")
    rep.stats["feature_tree"] = "read; sketches only (no saved solid checked)"
    return result


def _feature_tree(design: dict, path: str, name: str, rep: Report) -> dict:
    """A part's own feature tree (F-006): recorded in the metadata, and used in place of the
    imported solid when every feature is decoded and its rebuild in SolidCraft matches the solid
    SolidWorks saved. Otherwise the part keeps its imported solid."""
    from . import features as tree, verify
    try:
        sw = SwFile(path)
        feats = tree.read(sw)
    except Exception as e:  # noqa: BLE001 - an unreadable tree must not lose the part
        rep.warn(f"{name}: feature tree not read ({type(e).__name__}: {e})")
        return design
    if feats is None:
        rep.stats["feature_tree"] = "not read (this file's feature stream isn't numbered yet)"
        return design
    from . import sketchtext
    saved_vertices = sketchtext.prepare_saved_text(sw, feats)
    design["metadata"][METADATA_KEY]["feature_tree"] = verify.tree_summary(feats)
    tbd = [f.name for f in feats if f.kind == "tbd"]
    if tbd:
        rep.stats["features_tbd"] = len(tbd)
    from . import standalone
    summary = design["metadata"][METADATA_KEY]["feature_tree"]
    cli = verify.find_cli()
    if not cli:
        if standalone.applies(feats):
            _candidate, _count = standalone.append(feats, design, summary)
            standalone.reject(summary)
        rep.stats["feature_tree"] = "read; not rebuilt (solidcraft-cli not found to check it)"
        return design
    status = verify.kernel_status(cli)   # what checked the rebuild, and whether it is current
    design["metadata"][METADATA_KEY]["rebuild_check"] = verify.kernel_line(status)
    if status["stale"]:
        rep.warn(f"{name}: the rebuild was checked with a stale SolidCraft ({status['why']})")
    if standalone.applies(feats):
        import json
        import tempfile
        candidate, count = standalone.append(feats, design, summary)
        checked = count == 0
        if count:
            try:
                with tempfile.TemporaryDirectory(prefix="sw2sc-sketches-") as tmp:
                    a, b = os.path.join(tmp, "reference.solidcraft"), os.path.join(tmp, "candidate.solidcraft")
                    with open(a, "w", encoding="utf-8") as f:
                        json.dump(design, f, allow_nan=False)
                    with open(b, "w", encoding="utf-8") as f:
                        json.dump(candidate, f, allow_nan=False)
                    checked = verify.same(verify.evaluate(cli, b), verify.evaluate(cli, a)) and verify.same_shape(cli, a, b)
            except (OSError, ValueError, TypeError):
                checked = False
        if checked:
            design = candidate
            hide_sketches(design, feats)
        else:
            standalone.reject(summary)
        design["metadata"][METADATA_KEY]["feature_tree"] = summary
        for entry in summary:
            if entry["status"] == "tbd":
                rep.warn(f"{entry['name']}: {entry.get('why', 'unresolved')}")
        rep.stats["sketch_dimensions"] = verify.sketch_dimension_coverage(feats, design)
        rep.stats["feature_tree"] = f"imported solid with {count if checked else 0} independent sketches"
        return design
    cid = design["components"][0]["id"] if design.get("components") else None
    base = design["next_id"]
    keep = verify.KEEP["on"]
    verify.KEEP["partial"] = None

    def placed(built):
        """The design that is delivered: the rebuilt features in place of the imported solid."""
        out = _renumbered_features(built, base, cid)
        final = dict(design, format=built["format"], features=out, next_id=base + len(out),
                     params=list(design.get("params", [])) + list(built.get("params", [])))
        hide_sketches(final, feats)
        return final
    # (with the partial tree wanted, what can be written is tried even where not all is read)
    everything, unread = feats, []
    if keep and not verify.fully_decoded(feats):
        feats, unread = verify.readable(feats)
    built = verify.rebuild(feats, design, name, cli, placed, saved_vertices=saved_vertices)
    suppressed = verify.left_out() if built else []   # (rounds SolidCraft can't build: `left_out`)
    if not built:
        if keep and verify.KEEP["partial"]:
            return _partial_delivery(design, verify.KEEP["partial"], unread, placed, everything, name, rep)
        rep.stats["feature_tree"] = "read; kept the imported solid (not every feature converts yet)" \
            if not verify.fully_decoded(everything) else "read; kept the imported solid (rebuild didn't match)"
        if keep:
            rep.warn(f"{name}: no tree to keep: nothing that makes a solid could be built")
        return design
    # SolidWorks offsets as SolidCraft's own offsets, where that rebuilds the same solid
    from . import native
    nat = native.offsets(built, feats, cli) if not suppressed else None
    if nat:
        import json, tempfile
        with tempfile.TemporaryDirectory(prefix="sw2sc-offset-") as tmp:
            a, b_ = os.path.join(tmp, "a.solidcraft"), os.path.join(tmp, "b.solidcraft")
            json.dump(built, open(a, "w", encoding="utf-8"))
            json.dump(nat, open(b_, "w", encoding="utf-8"))
            if verify.same(verify.evaluate(cli, b_), verify.evaluate(cli, a)) and verify.same_shape(cli, a, b_):
                built = nat
                rep.stats["sketch_offsets"] = "native SolidCraft offsets"
    final = placed(built)
    feats_out = final["features"]
    # the final design, components and all, must still match the imported solid (the search has
    # checked that, unless something was changed in it since)
    import json, tempfile
    with tempfile.TemporaryDirectory(prefix="sw2sc-tree-") as tmp:
        a, b_ = os.path.join(tmp, "a.solidcraft"), os.path.join(tmp, "b.solidcraft")
        json.dump(design, open(a, "w", encoding="utf-8"))
        json.dump(final, open(b_, "w", encoding="utf-8"))
        if not verify.checked(final) and (
                not verify.same(verify.evaluate(cli, b_), verify.evaluate(cli, a)) or not verify.same_shape(cli, a, b_)):
            if keep:
                partial = {"design": built, "missing": [],
                           "suppressed": [(n, f"SolidCraft can't build it: {why}") for n, why in suppressed]}
                return _partial_delivery(design, partial, unread, placed, everything, name, rep)
            rep.stats["feature_tree"] = "read; kept the imported solid (the rebuilt design didn't match)"
            return design
    if not suppressed:
        from . import on_face
        final = on_face.attach(design, final, feats, cli) or final
        feats_out = final["features"]
    coverage = verify.sketch_dimension_coverage(feats, final)
    rep.stats["sketch_dimensions"] = coverage
    if coverage["missing"]:
        rep.warn(f"{name}: {len(coverage['missing'])} decoded sketch dimensions do not drive constraints in the delivered tree")
    rep.stats["feature_tree"] = f"rebuilt from its {len(feats_out)} features (shape checked)"
    if suppressed:
        names = ", ".join(n for n, _why in suppressed)
        rep.stats["feature_tree"] = (f"rebuilt from its {len(feats_out)} features, but NOT the original shape: SolidCraft can't build "
                                     f"{names}, left suppressed. The rest agrees")
        for feature, why in suppressed:
            rep.warn(f"{feature}: suppressed, so the shape differs from the original here. SolidCraft refuses it ({why})")
            for s in final["metadata"][METADATA_KEY]["feature_tree"]:
                if s["name"] == feature:
                    s.update(status="suppressed", why=why)
    # the part's colours, which the imported solid carried in its STEP styles (F-014)
    from . import colours
    try:
        looks, said = colours.appearances(SwFile(path), [n for g in feats_out for n in g.get("body_names", [])])
    except Exception as e:  # noqa: BLE001 - colours must not lose the rebuilt tree
        looks, said = None, f"colours not carried ({type(e).__name__}: {e})"
    if looks:
        final["appearances"] = looks
    rep.stats["colours"] = said
    return final


def _partial_delivery(design: dict, partial: dict, unread: list, placed, everything: list, name: str, rep: Report) -> dict:
    """The tree as far as it builds, in place of the imported solid (`--keep-tree`): it says that
    the shape does not match, and which features are suppressed or missing."""
    from . import verify
    out = placed(partial["design"])
    suppressed, missing = partial["suppressed"], unread + partial["missing"]
    for status, items in (("suppressed", suppressed), ("missing", missing)):
        for feature, why in items:
            rep.warn(f"{feature}: {'suppressed' if status == 'suppressed' else 'not in the tree'}: {why}")
            for s in out["metadata"][METADATA_KEY]["feature_tree"]:
                if s["name"] == feature:
                    s.update(status=status, why=why)
    said = "The shape does NOT match the original."
    if suppressed:
        said += f" Suppressed: {', '.join(n for n, _ in suppressed)}."
    if missing:
        said += f" Not in the tree: {', '.join(n for n, _ in missing)}."
    if not suppressed and not missing:
        said += " Every feature builds, but the result differs: check each against your part."
    rep.warn(f"{name}: {said}")
    if verify.KEEP.get("not_compared"):
        rep.warn(f"{name}: the shape could not be compared: {verify.KEEP['not_compared']}. "
                 "Nothing checked the tree, so extrusion directions and sides are first guesses: check each one.")
    rep.stats["sketch_dimensions"] = verify.sketch_dimension_coverage(everything, out)
    rep.stats["feature_tree"] = (f"NOT the original shape: kept as far as it builds "
                                 f"({len(suppressed)} suppressed, {len(missing)} not in the tree)")
    return out


def write(design: dict, out_path: str) -> None:
    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    tmp = out_path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fh:
        json.dump(design, fh, indent=2, ensure_ascii=False)
    os.replace(tmp, out_path)
