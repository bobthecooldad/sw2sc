"""Sketches SolidWorks hides stay hidden: read from the part's display states."""
import struct

from sw2sc import features, solidcraft, visibility

SHOWN, HIDDEN = 5, 9    # object numbers


def _state(shown):
    return struct.pack("<5I", 1, shown, 6, 1, 0)


def _stream(records, written=0):
    """A state is an object number; the first hidden one is written out where it is used."""
    b = bytes(8) + b"\xff\xff\x01\x00\x1e\x00visStateVisualStateAttribute_c" + _state(1)
    out = False
    for n, (fid, states) in enumerate(records):
        b += struct.pack("<H", 0x8006) if n else b"\xff\xff\x01\x00\x0f\x00moCompFeature_c"
        b += struct.pack("<H", 0x8002) + bytes(43) + b"\xff" * 16 + bytes(8) + struct.pack("<3I", fid, 77, len(states))
        for k, s in enumerate(states):
            b += struct.pack("<IIH", k + 1, 2, 3)
            if s == HIDDEN and not out:
                out = True
                b += struct.pack("<H", 0x8000 | SHOWN - 1) + _state(written)
            else:
                b += struct.pack("<H", s)
    return b


RECORDS = [(20, [SHOWN, SHOWN]), (21, [HIDDEN, HIDDEN]), (22, [SHOWN, HIDDEN]), (23, [HIDDEN, HIDDEN])]


def test_a_feature_hidden_in_every_display_state_is_hidden():
    assert visibility.hidden_features(_stream(RECORDS)) == {21, 23}
    assert visibility.hidden_features(_stream(RECORDS[1:])) == {21, 23}


def test_a_record_read_otherwise_hides_nothing():
    records = [(20, [SHOWN]), (21, [HIDDEN])]
    whole = _stream(records)
    assert visibility.hidden_features(whole) == {21}
    for other in (b"", _stream(records, written=1), whole[:-1], whole + b"\xff\xff\x01\x00\x0f\x00moCompFeature_c"):
        assert visibility.hidden_features(other) == frozenset()


def test_only_the_hidden_sketches_are_hidden_in_the_design():
    feats = [features.Feature(kind, name, n, "") for n, (kind, name) in enumerate((("sketch", "A"), ("sketch", "B"), ("boss", "C")))]
    design = {"features": [{"id": 4, "type": "sketch", "name": "A"}, {"id": 5, "type": "sketch", "name": "B"},
                           {"id": 6, "type": "extrude", "name": "C"}]}
    visibility.hide_sketches(design, feats)
    assert "visibility" not in design
    feats[1].hidden = feats[2].hidden = True
    visibility.hide_sketches(design, feats)
    assert design["visibility"] == {"hidden_sketches": [5]}


def test_the_point_an_extrude_ends_at_follows_the_renumbering():
    built = {"features": [{"id": 1, "type": "sketch", "name": "A"}, {"id": 2, "type": "sketch", "name": "B"},
                          {"id": 3, "type": "extrude", "name": "C", "sketch": 2,
                           "extent": {"distance": "0", "to_ref": {"type": "sketch_point", "sketch": 1, "point": "p7"}}}]}
    out = solidcraft._renumbered_features(built, 10, None)
    assert out[2]["extent"]["to_ref"] == {"type": "sketch_point", "sketch": 10, "point": "p7"}
    assert built["features"][2]["extent"]["to_ref"]["sketch"] == 1
