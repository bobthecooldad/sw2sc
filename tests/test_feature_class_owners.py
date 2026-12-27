from sw2sc import archive, features, sketchread  # features initializes the reader modules


def named(offset, cls, introduced, name):
    return offset, archive.Record(offset, offset + 1, cls, introduced), name


def test_class_ownership_recovers_only_independently_introduced_classes():
    records = [named(1, "AlphaClass", True, "First"),
               named(2, "BetaClass", True, "Second"),
               named(3, "BetaClass", False, "Third"),
               named(4, "UnknownClass", False, "Fourth")]
    types = {"First": ("Feature", "Alpha"), "Second": ("Feature", "Beta"),
             "Third": ("Feature", "Alpha"), "Fourth": ("Feature", "Alpha")}
    recovered = sketchread._recover_class_owners(records, types)
    assert [r.cls for _, r, _ in recovered] == ["AlphaClass", "BetaClass", "AlphaClass", "UnknownClass"]
    assert recovered[2][1].offset == records[2][1].offset
    assert recovered[2][1].number == records[2][1].number
    kw = '<Feature id="1" Name="First" Type="Alpha"/><Feature id="2" Name="Second" Type="Beta"/>'
    kw += '<Feature id="3" Name="Third" Type="Alpha"/><Feature id="4" Name="Fourth" Type="Alpha"/>'
    assert [r.cls for _, r, _ in sketchread._recover(b"", records, kw)] == [r.cls for _, r, _ in recovered]


def test_class_ownership_preserves_ambiguous_and_unconfirmed_records():
    records = [named(1, "AlphaClass", True, "First"),
               named(2, "BetaClass", True, "Second"),
               named(3, "OtherAlphaClass", True, "Third"),
               named(4, "BetaClass", False, "Fourth")]
    types = {"First": ("Feature", "Alpha"), "Second": ("Feature", "Beta"),
             "Third": ("Feature", "Alpha"), "Fourth": ("Feature", "Alpha")}
    assert sketchread._recover_class_owners(records, types) == records
    types["Third"] = ("Feature", "Gamma")
    types["Fourth"] = ("Extrusion", "Alpha")
    assert sketchread._recover_class_owners(records, types) == records
    types["Fourth"] = ("Feature", "Alpha")
    types["Second"] = ("Feature", "Alpha")
    assert sketchread._recover_class_owners(records, types) == records
    types["Second"] = ("Feature", "Beta")
    types["Third"] = ("Feature", "Other")
    types["First"] = ("Feature", "Alpha")
    synthetic = [(None, r, n) if n == "Fourth" else (k, r, n) for k, r, n in records]
    assert sketchread._recover_class_owners(synthetic, types) == synthetic
