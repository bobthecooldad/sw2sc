"""Colours for a part rebuilt from its feature tree (F-014).

The imported solid carries the part's colours in its STEP styles; a rebuilt tree makes new bodies
and faces, so its colours are written as the design's own appearances: the body's colour by the
rebuilt body's name, and each coloured face by a point inside the saved face, which SolidCraft
finds its face again by. Only for a part of one body rebuilt as one body: with more, which saved
body is which rebuilt one isn't known here.
"""
from __future__ import annotations

from . import geometry, parasolid, xtgeom
from .swfile import SwFile


def look(rgb) -> dict:
    """A SolidCraft look for an RGB colour in fractions: unnamed, as a file's colour is."""
    r, g, b = (int(round(min(1.0, max(0.0, c)) * 255)) for c in rgb)
    return {"name": f"Custom({r},{g},{b})", "color": [r, g, b], "opacity": 1.0}


def appearances(sw: SwFile, body_names: list) -> tuple[dict | None, str]:
    """The design's `appearances` for the rebuilt body, and a line on what was carried."""
    if len(body_names) != 1:
        return None, f"colours not carried: the rebuild has {len(body_names)} bodies"
    sources = geometry.parasolid_sources(sw)
    if len(sources) != 1:
        return None, f"colours not carried: {len(sources)} saved bodies"
    try:
        part = parasolid.read(sources[0][1])
    except parasolid.XtError as e:
        return None, f"colours not carried: geometry unreadable ({e})"
    solids = [b for b in part.of_type("BODY") if b.f.get("body_type") == 1]   # 1: solid
    if len(solids) != 1:
        return None, f"colours not carried: {len(solids)} saved solid bodies"
    name, body = body_names[0], solids[0]
    body_rgb = xtgeom._colour(part, body)
    conv = xtgeom.Converter(part)
    faces, missed = [], 0
    for fn in part.of_type("FACE"):
        rgb = xtgeom._colour(part, fn)
        if rgb is None or rgb == body_rgb:
            continue
        q = conv.face_point(fn.index)
        if q is None:
            missed += 1
            continue
        faces.append({"body": name, "point": [round(c * 1000, 6) for c in q], "look": look(rgb)})
    out = {}
    if body_rgb is not None:
        out["bodies"] = {name: look(body_rgb)}
    if faces:
        out["faces"] = faces
    if not out:
        return None, "no colours to carry" if not missed else f"colours not carried: {missed} faces placed nowhere"
    said = (["the body's colour"] if body_rgb is not None else []) + ([f"{len(faces)} face colours"] if faces else [])
    return out, "carried " + " and ".join(said) + (f" ({missed} faces left out)" if missed else "")
