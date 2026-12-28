"""Rounds of old files, whose faces are named by number once they have been written."""
import struct
from types import SimpleNamespace

from sw2sc import written_faces as wf

SIDE, END, ROUND, REF, LIST, RECORD, STRING, EDGE, RESULT = (0x80B9, 0x80C2, 0x8328, 0x80BB, 0x82D1, 0x80BD, 0x80BF, 0x8157, 0x812C)
TAGS = {SIDE: "moFromSktEntSurfIdRep_c", END: "moEndFaceSurfIdRep_c", 0x8328: "moFilletSurfIdRep_c"}


class Writer:
    """Writes objects as such a file does: in full once, then by number."""

    def __init__(self, start):
        self.b, self.n, self.at, self.record = b"", start, {}, None
        self.older = False              # as records kept from an older save are written

    def u16(self, *v):
        self.b += struct.pack("<%dH" % len(v), *v)

    def tag(self, t):
        self.u16(t)
        self.n += 1
        return self.n - 1

    def text(self, s):
        self.b += b"\xff\xfe\xff" + bytes([len(s)]) + s.encode("utf-16-le")

    def face(self, tag, fid, value):
        key = tag, fid, value
        if key in self.at:
            self.u16(self.at[key])
            return
        self.at[key] = self.tag(tag)
        self.u16(0)
        self.tag(REF)
        if self.record is None:             # the save record is written with the first face
            self.record = self.tag(RECORD)
            for s in ("folder", "part"):
                self.tag(STRING)
                self.text(s)
            self.b += b"\x02\0\0" + b"\x11\x22\x33\x34"
            self.text("")
            self.text("")
            self.b += bytes(1) + b"\x11\x22\x33\x34" + bytes(8) + b"\1\0\0\0"
            self.b += bytes(5 if self.older else 0)
            self.text("")
            self.b += b"\xff" * 4 + bytes(4) + b"\x11\x22\x33\x34"
        else:
            self.u16(self.record)
        self.b += struct.pack("<I4sI", fid, b"\x40\x1a\x0a\x35", value)
        if tag == END:
            self.b += (b"\xfe" if self.older else b"\xff") + b"\xff" * 3

    def round(self, own, edges, name=None):
        """One round; returns where it starts and ends."""
        s = len(self.b)
        self.b += b"\x01\x02\x03\x04"
        for k in range(1, len(edges) + 1):
            if name and k == 1:             # its class is written with it
                self.b += b"\xff\xff\1\0" + struct.pack("<H", len(name)) + name
                tag, self.n = 0x8000 | self.n, self.n + 1
                self.at[ROUND, own, k] = self.n
                self.n += 1
                self.u16(0)
                self.tag(REF)
                self.u16(self.record)
                self.b += struct.pack("<I4sI", own, b"\x40\x1a\x0a\x35", k)
            elif name:
                self.face(tag, own, k)
                self.at[ROUND, own, k] = self.at.pop((tag, own, k))
            else:
                self.face(ROUND, own, k)
        self.u16(len(edges))
        lists = []
        for quad in edges:
            lists.append(self.tag(LIST))
            self.b += b"\1" + bytes(7) + b"\4\0\0\0\0\2\0\0" + b"\x9c\4\0\0" + b"\x7d\xc3\x94\x25\xad\x49\xb2\x54" * 2 + bytes(2)
            for f in quad:
                self.face(*f)
            self.b += bytes(8)
            if self.older:
                self.b += b"\xf0\x0a" + bytes(6)
        self.tag(EDGE)
        self.u16(len(edges))
        for number in lists[::-1]:
            self.tag(0x8331)
            self.tag(RESULT)
            self.b += b"\xcf\1" + bytes(5) + b"\x66" + bytes(20) + b"\xff" * 16 + bytes(9)
            self.u16(number)
            self.b += bytes(60)
        return s, len(self.b)


A, B, C, D = (SIDE, 26, 1), (SIDE, 26, 2), (SIDE, 26, 3), (SIDE, 26, 4)
TOP, BOTTOM = (END, 26, 1), (END, 26, 0)


def plain(faces):
    return tuple(("end" if t == END else "side", f, v) for t, f, v in faces)


def test_every_edge_of_a_chain_of_rounds_is_read():
    w = Writer(700)
    first = [(TOP, A, B, D), (A, B, TOP, BOTTOM), (BOTTOM, A, B, D)]
    second = [(TOP, C, B, D), ((ROUND, 28, 1), C, TOP, TOP), (C, D, TOP, BOTTOM)]
    closed = [(TOP, (SIDE, 30, 1), (SIDE, 30, 1), (SIDE, 30, 1))]
    spans = [w.round(28, first), w.round(31, second), w.round(33, closed)]
    got = wf.edges(w.b, spans, {26, 28, 30, 31, 33}, TAGS)
    want = [[plain(q) for q in e] for e in (first, second, closed)]
    assert [got[s] for s, _e in spans] == want


def test_a_longer_save_record_another_end_mark_and_longer_lists_are_read():
    w = Writer(700)
    w.older = True
    first = [(TOP, A, B, D), (A, B, TOP, BOTTOM), (BOTTOM, A, B, D)]
    second = [(TOP, C, B, D), (C, D, TOP, BOTTOM)]
    spans = [w.round(28, first), w.round(31, second)]
    got = wf.edges(w.b, spans, {26, 28, 31}, TAGS)
    assert [got[s] for s, _e in spans] == [[plain(q) for q in e] for e in (first, second)]


def test_faces_first_written_outside_a_round_are_numbered_by_the_records():
    w = Writer(700)
    at = {}
    for f in (A, B, TOP, BOTTOM):           # written by the feature that made them
        at[len(w.b)] = w.n
        w.face(*f)
    records = [SimpleNamespace(offset=o, number=n) for o, n in at.items()]
    edges = [(A, B, TOP, BOTTOM), (B, A, TOP, BOTTOM)]
    span = w.round(28, edges)
    records.append(SimpleNamespace(offset=span[0], number=w.at[ROUND, 28, 1]))
    got = wf.edges(w.b, [span], {26, 28}, TAGS, lambda: records)
    assert got == {span[0]: [plain(q) for q in edges]}


def test_a_class_written_with_the_first_face_gives_the_number():
    w = Writer(300)
    w.round(27, [(A, B, TOP, BOTTOM)])
    edges = [(A, C, TOP, BOTTOM), (B, C, TOP, BOTTOM)]
    span = w.round(28, edges, name=b"moFilletSurfIdRep_c")
    # the count of the classes can be off in an old file: the tag of the next face is not
    got = wf.edges(w.b, [(0, span[0]), span], {26, 27, 28}, {SIDE: TAGS[SIDE], END: TAGS[END], 0x8111: "moFilletSurfIdRep_c"})
    assert got[span[0]] == [plain(q) for q in edges]


def test_a_number_that_names_no_known_face_leaves_the_round_unread():
    w = Writer(700)
    w.round(28, [(A, B, TOP, BOTTOM)])
    cut = len(w.b)
    s, e = w.round(31, [(A, C, TOP, BOTTOM)])
    assert wf.edges(w.b[cut:], [(s - cut, e - cut)], {26, 28, 31}, TAGS) == {}


def test_one_number_that_names_nothing_costs_only_the_edges_with_it_as_a_side():
    E = (SIDE, 99, 5)                       # a face of no feature of the tree: no reader finds it

    def read(last):
        w = Writer(700)
        first = w.round(28, [(A, B, TOP, BOTTOM), (C, D, TOP, BOTTOM)])
        w.face(*E)
        span = w.round(31, last)
        return wf.edges(w.b, [first, span], {26, 28, 31}, TAGS).get(span[0])

    # an unknown face at an end is given as a side; the edge with it as a side is left out
    got = read([(A, B, E, TOP), (B, C, TOP, BOTTOM), (C, D, TOP, BOTTOM), (A, E, TOP, BOTTOM)])
    assert got == [plain(q) for q in [(A, B, A, TOP), (B, C, TOP, BOTTOM), (C, D, TOP, BOTTOM)]]
    # two edges in four without their sides leave the round unread
    assert read([(A, B, TOP, BOTTOM), (B, C, TOP, BOTTOM), (A, E, TOP, BOTTOM), (E, C, TOP, BOTTOM)]) is None


def test_a_file_that_writes_every_face_in_full_is_left_to_the_other_reader():
    w = Writer(700)
    span = w.round(28, [(A, B, TOP, BOTTOM)])
    assert wf.edges(w.b, [span], {26, 28}, TAGS) == {}


def shown(*values, mark=b"\xff\xfe\xff\x01R\0"):
    b = bytes(20) + mark + bytes(30)
    for v in values:
        d = struct.pack("<d", v)
        b += b"\xff" * 4 + d + b"\x08\0\0\0\x10\0\0\0\1\0\0\0\2\0\0\0" + d + bytes(12)
    return b


def test_the_radius_its_dimension_shows():
    b = shown(0.003)
    assert wf.shown_radius(b, 0, len(b)) == 0.003
    b = shown(0.003, 0.003)
    assert wf.shown_radius(b, 0, len(b)) == 0.003
    for b in (shown(0.003, 0.004), shown(), shown(0.003, mark=b""), shown(-1.0)):
        assert wf.shown_radius(b, 0, len(b)) is None


def test_the_distance_its_dimension_shows():
    def distance(*pairs):
        b = bytes(50)
        for v, w in pairs:
            b += b"\xff" * 4 + struct.pack("<d", v) + b"\x08\0\0\0\x10\0\0\0\1\0\0\0\1\0\0\0" + struct.pack("<d", w) + bytes(12)
        return wf.shown_distance(b, 0, len(b), lambda mm: abs(mm - 0.5) < 0.05)
    assert distance((0.0005000000000000001, 0.0005)) == 0.0005
    # another dimension's value beside it; two that could both be meant; none listed
    assert distance((0.02, 0.02), (0.0005, 0.0005), (0.0005, 0.0005)) == 0.0005
    assert distance((0.0005, 0.0005), (0.00052, 0.00052)) is None
    assert distance((0.02, 0.02)) is None
    assert distance((0.0005, 0.0006)) is None
