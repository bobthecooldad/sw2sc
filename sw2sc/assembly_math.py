"""Vector and occurrence-frame operations for assembly conversion."""
from __future__ import annotations

import math

ZERO = (0., 0., 0.)
X = (1., 0., 0.)
Z = (0., 0., 1.)
IDENTITY = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.], [0., 0., 0., 1.]]


def add(a, b):
    return tuple(x + y for x, y in zip(a, b))


def sub(a, b):
    return tuple(x - y for x, y in zip(a, b))


def scale(a, s):
    return tuple(x * s for x in a)


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def cross(a, b):
    return (a[1]*b[2] - a[2]*b[1], a[2]*b[0] - a[0]*b[2], a[0]*b[1] - a[1]*b[0])


def norm(a):
    return math.sqrt(dot(a, a))


def unit(a):
    n = norm(a)
    return scale(a, 1. / n) if n > 1e-12 else None


def across(z):
    return unit(cross(z, X if abs(z[0]) < .9 else (0., 1., 0.)))


def world(t, v, point=False):
    return tuple(sum(t[i][k] * v[i] for i in range(3)) + (t[3][k] if point else 0.) for k in range(3))


def local(t, v, point=False):
    w = sub(v, t[3][:3]) if point else v
    return tuple(dot(t[i][:3], w) for i in range(3))


def compose(a, b):
    return [[*world(a, b[i][:3]), 0.] for i in range(3)] + [[*world(a, b[3][:3], True), 1.]]


def occurrence_for(occs, component):
    """Resolve a saved instance path, requiring a unique match at every level."""
    import re

    def core(s):
        return s[6:] if re.match(r"^[A-Z]-[0-9]{3}-.+", s) else s

    parent, chain = 0, []
    for seg in component.split("/"):
        inst = seg.rsplit("@", 1)[0]
        if "-" not in inst:
            return None
        base, num = inst.rsplit("-", 1)
        try:
            num = int(num)
        except ValueError:
            return None
        def matches(o, loose):
            name = o.get("name", "")
            stem, sep, n = name.rpartition(":")
            if not sep:
                stem, n = name, ""
            try:
                return int(n) == num and (stem == base or base in stem or stem in base or (loose and core(stem) == core(base)))
            except ValueError:
                return False
        found = [o for o in occs if o.get("parent") == parent and matches(o, False)]
        if not found:
            found = [o for o in occs if o.get("parent") == parent and matches(o, True)]
        if len(found) != 1:
            return None
        chain.append(found[0])
        parent = found[0]["component"]
    return chain or None


def side_for(occs, component, renamed=None):
    if component is None:
        return {"id": 0, "path": [0], "top": 0, "transform": IDENTITY, "component": 0}
    chain = occurrence_for(occs, component) or (renamed or {}).get(component)
    if not chain:
        return None
    if len(chain) > 1:
        top = chain[0]
        return dict(top, path=[top["id"]], top=top["id"], nested=True)
    return dict(chain[0], path=[chain[0]["id"]], top=chain[0]["id"])
