import struct

from sw2sc import archive, features, sheetread, sketchread


def parameter(name, value):
    return (b"\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le") + bytes(8)
            + b"\xff" * 4 + bytes(6) + struct.pack("<d", value))


def test_round_requires_size_and_selected_edges_or_sheet_evidence():
    def fillet():
        return features.Feature("fillet", "Round", 0, features.FILLET)

    missing = fillet()
    features._finish_round(missing, 0.002, False, False)
    assert missing.kind == "tbd" and missing.radius_mm is None
    corner = fillet()
    features._finish_round(corner, 0.002, True, False)
    assert (corner.kind, corner.radius_mm) == ("sheetcorner", 2.0)
    edged = fillet()
    edged.edges = [("a", "b")]
    features._finish_round(edged, 0.002, True, False)
    assert (edged.kind, edged.radius_mm) == ("fillet", 2.0)
    for radius in (None, 0.0, 1e-7, 10.0, float("inf"), float("nan")):
        invalid = fillet()
        invalid.edges = [("a", "b")]
        features._finish_round(invalid, radius, True, False)
        assert invalid.kind == "tbd" and invalid.radius_mm is None
    dimension = fillet()
    features._finish_round(dimension, 0.002, True, True)
    assert dimension.kind == "absorbed"


def test_draft_faces_ignore_nested_and_unrelated_references():
    def ref(tag, fid, value):
        return struct.pack("<HHHHIIII", tag, 0, 0x8002, 0, fid, 0, value, 0)

    parts = [bytes(24), ref(0x8001, 10, 1), ref(0x8001, 10, 1), bytes(24),
             ref(0x8003, 20, 6), bytes(24), ref(0x8003, 30, 5), bytes(24), ref(0x8003, 40, 2)]
    records = [archive.Record(i * 24, i + 1, cls, False) for i, cls in enumerate(
        ("moDraft_c", "moFaceRef_c", "moFaceRef_c", "moOther_c", "moFaceRef_c",
         "moOther_c", "moFaceRef_c", "moOther_c", "moFaceRef_c"))]
    data = b"".join(parts)
    tags = {0x8001: "moEndFaceSurfIdRep_c"}
    # The second reference is nested in the first. The last is outside the feature.
    assert features._draft_faces(data, records, 0, 168, tags, {10, 20, 30, 40}, 30) == [
        ("end", 10, 1), ("side", 20, 6)]
    assert features._draft_faces(data, records, None, len(data), tags, {10}, 30) == []


def test_hole_parameters_normalize_numbered_names_and_ignore_far_side():
    data = b"".join((parameter("Senkdurchmesser2 (Unten)", 0.009),
                     parameter("Bohrerdurchmesser2", 0.004),
                     parameter("Senkdurchmesser2 (Oben)", 0.008),
                     parameter("Senkwinkel3", 1.5707963267948966)))
    assert features._hole_params(data, 0, len(data)) == {
        "diameter": 4.0, "cs_diameter": 8.0, "cs_angle": 90.0}


def test_hole_dimensions_follow_only_explicit_child_sketches():
    kw = """<HoleWizard Name="A" DissectableChildren="4,5,6">
    <Sketch id="4" Name="Place" />
    <Sketch id="5" Name="Profile"><Dimension Name="Diameter2">4</Dimension>
    <Dimension Name="Depth">10</Dimension></Sketch>
    <Sketch id="6" Name="Other"><Dimension Name="Diameter">8</Dimension></Sketch>
    <Sketch id="7" Name="Unrelated"><Dimension Name="C-Sink Angle">90</Dimension></Sketch>"""
    assert features._hole_kw_sizes(kw, "A") == [("diameter", "4"), ("depth", "10")]
    assert features._hole_kw_sizes(kw, "Missing") == []


def test_slot_length_requires_marker_and_plausible_value():
    marker = b"\xff\xfe\xff\0\xff\xfe\xff\0\x01\0\0\0"
    assert features._slot_length(marker + struct.pack("<d", 0.0002)) is None
    assert features._slot_length(bytes(30) + struct.pack("<d", 0.012)) is None
    length, after = features._slot_length(marker + struct.pack("<dd", 0.012, 0.005))
    assert length == 0.012 and 0.005 in after


def test_sheet_conversion_keeps_only_complete_bend_selections():
    converted = features.Feature("sheetconvert", "Conversion", 0, "moSolidToSheetMetal_c")
    side, end = ("side", 10, 4), ("end", 10, 1)
    def read(groups):
        return sheetread.read("moOneBend_c", "Bend", 0, 0, b"", [None], "", [converted],
                              None, bend_groups=groups)

    assert read([(side, end, side, end)]).kind == "absorbed"
    assert converted.edges == [(side, end)] and converted.edge_ends == [(side, end)]
    read([])
    assert converted.bends_unread and not converted.edges and not converted.edge_ends
    read([(side, end, side, end)])
    assert converted.bends_unread and not converted.edges


def test_recovery_requires_both_class_and_node_tags():
    name = "Hole"
    encoded = b"\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le")
    invalid = b"\x01\x00\x02\x80" + encoded
    valid = b"\x01\x80\x03\x80" + encoded
    keywords = '<HoleWizard Name="Hole" />'
    assert sketchread._recover(invalid, [], keywords) == []
    recovered = sketchread._recover(invalid + valid, [], keywords)
    assert len(recovered) == 1
    assert recovered[0][1].offset == len(invalid)
    assert recovered[0][1].cls == features.HOLE


def test_feature_names_exclude_external_paths():
    record = archive.Record(0, 1, "moMoveCopyBody_c", False)

    def data(name):
        return b"\x01\x80\x02\x80\xff\xfe\xff" + bytes([len(name)]) + name.encode("utf-16le")

    assert features._name(data("Move1"), record) == "Move1"
    assert features._name(data("folder/part"), record) is None
    assert features._name(data("folder\\part"), record) is None
