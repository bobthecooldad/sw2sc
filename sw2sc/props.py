"""Custom (user-defined) document properties.

* 2015+ files keep them as XML (``docProps/custom.xml``, Office custom-properties
  schema).
* Older files keep them in the ``\\x05DocumentSummaryInformation`` stream, an OLE
  property set; this reader follows Microsoft's public [MS-OLEPS] specification.

Only the user-defined section is returned: ``{name: text}``.
"""
from __future__ import annotations

import re

import html

import struct
import xml.etree.ElementTree as ET

USER_DEFINED_FMTID = bytes.fromhex("05d5cdd59c2e1b10939708002b2cf9ae")
MAX_PROPS = 1024


def _clean(v: str) -> str:
    return "".join(ch for ch in v if ch >= " " or ch in "\t").strip()


def from_custom_xml(text: str | None) -> dict[str, str]:
    out: dict[str, str] = {}
    if not text:
        return out
    try:
        root = ET.fromstring(text.encode("utf-8"))
    except ET.ParseError:
        return out
    for section in root.iter():
        if section.tag.split("}")[-1] != "propertySection":
            continue
        if section.get("name") != "UserDefinedProperties":
            continue
        for prop in section:
            if prop.tag.split("}")[-1] != "property":
                continue
            name = prop.get("name") or ""
            if not name or len(out) >= MAX_PROPS:
                continue
            value = "".join(prop.itertext())
            out[name] = _clean(value)
    return out


def _decode(raw: bytes, codepage: int) -> str:
    enc = {65001: "utf-8", 1200: "utf-16-le", 1252: "cp1252", 936: "gbk", 932: "cp932"}.get(codepage, "latin-1")
    try:
        return raw.decode(enc, "replace").split("\0", 1)[0]
    except LookupError:
        return raw.decode("latin-1").split("\0", 1)[0]


def from_property_set(blob: bytes | None) -> dict[str, str]:
    out: dict[str, str] = {}
    if not blob or len(blob) < 48:
        return out
    try:
        nsections, = struct.unpack_from("<I", blob, 24)
        for s in range(min(nsections, 4)):
            fmtid = blob[28 + 20 * s:44 + 20 * s]
            offset, = struct.unpack_from("<I", blob, 44 + 20 * s)
            if fmtid == USER_DEFINED_FMTID:
                out.update(_section(blob, offset))
    except struct.error:
        pass
    return out


def _section(blob: bytes, base: int) -> dict[str, str]:
    _size, nprops = struct.unpack_from("<II", blob, base)
    nprops = min(nprops, MAX_PROPS)
    entries = [struct.unpack_from("<II", blob, base + 8 + 8 * i) for i in range(nprops)]
    offsets = dict(entries)
    codepage = 1252
    if 1 in offsets:
        vt, cp = struct.unpack_from("<IH", blob, base + offsets[1])
        if vt & 0xFFFF == 2:
            codepage = cp if cp < 0x8000 else cp - 0x10000 & 0xFFFF
    names: dict[int, str] = {}
    if 0 in offsets:
        p = base + offsets[0]
        count, = struct.unpack_from("<I", blob, p)
        p += 4
        for _ in range(min(count, MAX_PROPS)):
            pid, n = struct.unpack_from("<II", blob, p)
            p += 8
            if codepage == 1200:
                names[pid] = _decode(blob[p:p + 2 * n], 1200)
                p += 2 * n
                p += (-p) % 4
            else:
                names[pid] = _decode(blob[p:p + n], codepage)
                p += n
    out: dict[str, str] = {}
    for pid, off in entries:
        if pid in (0, 1) or pid not in names:
            continue
        val = _value(blob, base + off, codepage)
        if val is not None:
            out[names[pid]] = _clean(val)
    return out


def _value(blob: bytes, p: int, codepage: int) -> str | None:
    vt, = struct.unpack_from("<I", blob, p)
    vt &= 0xFFFF
    p += 4
    if vt == 0x1E:  # VT_LPSTR
        n, = struct.unpack_from("<I", blob, p)
        return _decode(blob[p + 4:p + 4 + n], codepage)
    if vt == 0x1F:  # VT_LPWSTR
        n, = struct.unpack_from("<I", blob, p)
        return _decode(blob[p + 4:p + 4 + 2 * n], 1200)
    if vt == 0x03:
        return str(struct.unpack_from("<i", blob, p)[0])
    if vt == 0x02:
        return str(struct.unpack_from("<h", blob, p)[0])
    if vt == 0x05:
        return repr(struct.unpack_from("<d", blob, p)[0])
    if vt == 0x0B:
        return "Yes" if struct.unpack_from("<h", blob, p)[0] else "No"
    return None

# What SolidWorks calls a property (template names in English and German) -> SolidCraft's field.
_FIELDS = {
    **dict.fromkeys(("artikelnummer", "teilenummer", "part number", "partnumber", "partno", "part no",
                     "zeichnungsnummer", "zeichnungsnr", "sachnummer", "number"), "part_number"),
    **dict.fromkeys(("benennung", "benennung_dt", "bezeichnung", "description", "beschreibung", "titel",
                     "title"), "description"),
    **dict.fromkeys(("revision", "rev", "index", "änderungsindex", "aenderungsindex"), "revision"),
    **dict.fromkeys(("oberflächenbehandlung", "oberflaechenbehandlung", "finish", "surface treatment",
                     "beschichtung"), "finish"),
}


def _set_values(text: str) -> dict:
    """The properties of one custom properties part: name -> value, unset ones left out."""
    out = {}
    for name, value in re.findall(r'<property name="([^"]+)"[^>]*>\s*<vt:\w+>([^<]*)</vt:\w+>', text):
        name, value = html.unescape(name), html.unescape(value)
        low = value.lower()
        unset = not value.strip() or any(t in low for t in (
            "<nicht festgelegt>", "<not specified>", "&lt;nicht festgelegt&gt;"))
        if name.strip() and not unset:
            out[name.strip()] = value.strip()
    return out


def _text_of(sw, stream: str) -> str | None:
    b = sw.streams.get(stream)
    if b is not None and b[:2] == b"\xff\xfe":
        return b[2:].decode("utf-16-le", "replace")
    return sw.xml(stream)


def _material(sw):
    """(name, density g/cm3, [r, g, b] or None) of the part's material."""
    m = re.search(r'<material name="([^"]+)"[^>]*>(.*?)</material>',
                  _text_of(sw, "swXmlContents/MATERIALTREE") or "", re.S)
    if not m:
        return None
    name = html.unescape(m[1]).split("|")[-1].strip()
    dens = re.search(r'<DENS [^>]*value="([0-9.eE+-]+)"', m[2])
    try:
        density = float(dens[1]) if dens else 0.0
    except ValueError:
        return None
    rgb = re.search(r'<swatchcolor RGB="([0-9a-fA-F]{6})"', m[2])
    colour = [int(rgb[1][k:k + 2], 16) for k in (0, 2, 4)] if rgb else None
    return (name, density / 1000.0, colour) if density > 0 and name else None


def apply(sw, design: dict, bodies: list, metadata_key: str) -> None:
    """Writes the part's properties and material into `design` (its component 1), the material
    assigned to `bodies`."""
    found = _set_values(sw.xml("docProps/custom.xml") or "")
    # the first configuration's own properties stand over the part's (or those of the one
    # configuration the part was cut down to)
    own = [n for n in sw.streams if n.startswith("docProps/Config-") and n.endswith("-Properties.xml")]
    found.update(_set_values(sw.xml(own[0] if len(own) == 1 else "docProps/Config-0-Properties.xml") or ""))
    fields: dict = {}
    for k, v in found.items():
        field = _FIELDS.get(k.strip().lower())
        if field:
            fields.setdefault(field, v)
    # the design's own too: a design placed in an assembly brings those along, not its part's
    if fields:
        for f, v in fields.items():
            design.setdefault("metadata", {}).setdefault(f, v)
    comp = next((c for c in design.get("components", []) if c.get("id") == 1), None)
    if comp is None:
        return
    if found:
        meta = comp.setdefault("metadata", {})
        for f, v in fields.items():
            meta.setdefault(f, v)
        comp["properties"] = found
    core = sw.xml("docProps/core.xml") or ""
    document = {}
    for tag, key in (("dc:creator", "author"), ("(?:cp|dc):lastModifiedBy", "last_modified_by"),
                     ("dcterms:created", "created"), ("dcterms:modified", "modified")):
        m = re.search(rf"<{tag}[^>]*>([^<]*)</{tag}>", core)
        if m and html.unescape(m[1]).strip():
            document[key] = html.unescape(m[1]).strip()
    info = comp.get("metadata", {}).get(metadata_key)
    if document and isinstance(info, dict):
        info["document"] = document
    material = _material(sw)
    if material:
        name, density, colour = material
        look = {"name": name, "opacity": 1.0}
        if colour:
            look["color"] = colour
        design["user_materials"] = [{"name": name, "density": density, "appearance": look}]
        if bodies:
            design["materials"] = {b: name for b in bodies}
