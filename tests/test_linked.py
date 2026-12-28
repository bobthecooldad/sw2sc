"""The linked-file import's plan, names and comparison (made-up assemblies, no SolidCraft needed)."""
import unittest

from sw2sc import linked, model, props, solidcraft


def at(x):
    """A stored placement: the axes, then the offset in metres."""
    return [1.0, 0, 0, 0, 0, 1.0, 0, 0, 0, 0, 1.0, 0, x, 0, 0, 1.0]


def inst(name, number, ref, transform, hidden=False):
    return model.Reference("", name, number, ref, "", False, hidden, False, False, transform)


def mdl(mid, file, conf, refs=()):
    kind = "ASSEMBLY" if file.endswith("sldasm") else "PART"
    return model.ModelDef(mid, file, conf, "X:\\work\\" + file, kind, None, list(refs))


def tree(*models):
    return model.Tree({m.id: m for m in models}, models[0].id)


def machine():
    """A frame placed once and a wheel placed twice, both with grommets."""
    return tree(
        mdl("1", "machine.sldasm", "Default", [inst("wheel", 1, "2", at(0.1)), inst("wheel", 2, "2", at(0.2)),
                                               inst("shim", 1, "3", at(0.0)), inst("grommet", 1, "5", at(0.0))]),
        mdl("2", "wheel.sldasm", "Default", [inst("grommet", 1, "4", at(0.0), hidden=True),
                                             inst("grommet", 2, "4", at(0.3))]),
        mdl("3", "shim.sldprt", "Default"),
        mdl("4", "grommet.sldprt", "grommet M8"),
        mdl("5", "grommet.sldprt", "wide"))


def found(saved):
    return model.basename(saved)


def listed(names, solids):
    return lambda _path: linked.Configs([(n, i) for i, n in enumerate(names)], list(solids))


SIZES = ("Default", "grommet M8", "wide")


def outs(p):
    return sorted(d.out for d in p.parts), [a.doc.out for a in p.assemblies]


def writer(plan, bodies):
    parts = [linked.PartDone(bodies=bodies(d)) for d in plan.parts]
    return linked.Writer(plan, ".", None, parts, False)


class PlanTests(unittest.TestCase):
    def test_a_configurations_solid_is_found_by_its_name(self):
        part = linked.Configs([("short", 45), ("long", 38)], [38, 45])
        self.assertEqual((part.solid_for("short"), part.solid_for("long")), (45, 38))
        part = linked.Configs([("a", 0), ("b", 1)], [0])
        self.assertEqual([part.solid_for(n) for n in "abc"], [0, None, None])
        self.assertEqual(linked.Configs([("renamed", 0)], [0]).solid_for("old"), 0)
        self.assertIsNone(linked.Configs([], [0, 1]).solid_for("a"))

    def test_each_file_is_written_once_and_children_come_first(self):
        p = linked.plan(machine(), found, listed(SIZES, [0, 1, 2]))
        self.assertEqual(outs(p), (["grommet M8.scprt", "grommet [wide].scprt", "shim.scprt"],
                                   ["wheel.scasm", "machine.scasm"]))
        self.assertEqual([c.name for c in p.assemblies[1].children], ["wheel:1", "wheel:2", "shim:1", "grommet:1"])
        self.assertEqual(p.assemblies[1].children[0].target, ("assembly", 0))
        self.assertEqual(p.assemblies[1].children[0].transform[3], [100.0, 0.0, 0.0, 1.0])
        self.assertEqual([c.hidden for c in p.assemblies[0].children], [True, False])
        self.assertEqual((p.notes, linked.placements(p)), ([], 8))

    def test_configurations_without_a_solid_share_the_files_first(self):
        p = linked.plan(machine(), found, listed(SIZES, [0]))
        self.assertEqual(outs(p)[0], ["grommet.scprt", "shim.scprt"])
        grommet = next(d for d in p.parts if d.name == "grommet")
        self.assertEqual((grommet.solid_of, grommet.undetermined), (None, True))
        self.assertEqual(p.notes[0]["what"], "One solid for several configurations")

    def test_what_cannot_be_placed_is_said_and_left_out(self):
        mirrored = at(0.0)
        mirrored[0] = -1.0
        t = tree(mdl("1", "top.sldasm", "Default", [inst("sub", 1, "2", at(0.0)), inst("shim", 1, "3", mirrored),
                                                    inst("gone", 1, "9", at(0.0)), inst("lost", 1, "4", at(0.0))]),
                 mdl("2", "sub.sldasm", "Default", [inst("top", 1, "1", at(0.0)), inst("sub", 1, "2", at(0.0))]),
                 mdl("3", "shim.sldprt", "Default"), mdl("4", "lost.sldprt", "Default"))
        p = linked.plan(t, lambda f: None if "lost" in f else f, listed(["Default"], [0]))
        self.assertEqual(outs(p), (["lost.scprt"], ["sub.scasm", "top.scasm"]))
        self.assertEqual([(n["what"], n["subject"]) for n in p.notes],
                         [("Not placed", "top:1 in sub"), ("Not placed", "sub:1 in sub"),
                          ("Not placed", "shim:1 in top"), ("Not placed", "gone:1 in top"), ("Part not found", "lost")])

    def test_file_names_suit_every_system(self):
        names = {'a/b: "c"?': "a_b_ _c__", " shim. ": "shim", "con": "_con", "COM1.x": "_COM1.x", "...": "unnamed"}
        for name, want in names.items():
            self.assertEqual(linked.file_name(name), want)


class CompareTests(unittest.TestCase):
    def test_placements_are_matched_by_part_and_place_not_by_order(self):
        p, q = solidcraft._matrix(at(0.0)), solidcraft._matrix(at(0.5))
        self.assertEqual(linked.matched([("grommet", p), ("grommet", q), ("grommet", q), ("bolt", p)],
                                        [("grommet", q), ("grommet (2)", p), ("grommets", q), ("bolt", q)]),
                         [1, 0, None, None])
        self.assertEqual(linked.row_major(q), [1.0, 0, 0, 500.0, 0, 1.0, 0, 0, 0, 0, 1.0, 0])

    def test_a_part_without_a_body_is_counted_and_not_matching(self):
        p = linked.plan(machine(), found, listed(SIZES, [0, 1, 2]))
        out = {"placements": 0, "matching": 0, "notes": []}
        writer(p, lambda d: int(d.name != "shim")).compare({"components": []}, [True, True], out)
        self.assertEqual((out["placements"], out["matching"]), (linked.placements(p) - 2, 0))
        self.assertIn(linked.note("Not as SolidWorks has it", "shim:1", "left out: it has no body"), out["notes"])
        self.assertEqual(linked.refusal([{"error": None}, {"error": "STEP import: no bodies"}]),
                         "STEP import: no bodies")

    def test_hidden_placements_are_found_at_every_depth(self):
        plan = linked.plan(machine(), found, listed(SIZES, [0, 1, 2]))
        p0, p1, p2, p3 = (solidcraft._matrix(at(x)) for x in (0.0, 0.1, 0.2, 0.3))

        def occ(i, component, parent, transform):
            return {"id": i, "component": component, "parent": parent, "transform": transform}
        # as SolidCraft saves it: the wheel's own placements once
        d = {"components": [{"id": 1, "name": "wheel"}, {"id": 2, "name": "grommet M8"}, {"id": 3, "name": "shim"},
                            {"id": 4, "name": "grommet [wide]"}],
             "occurrences": [occ(10, 1, 0, p1), occ(11, 2, 1, p3), occ(12, 2, 1, p0), occ(13, 1, 0, p2),
                             occ(14, 3, 0, p0), occ(15, 4, 0, p0)]}
        names, hidden = {}, []
        writer(plan, lambda d: 1).below(d, 0, plan.assemblies[1], [10, 13, 14, 15], [True, True], [], names, hidden)
        self.assertEqual(hidden, [[10, 12], [13, 12]])
        self.assertEqual((names[11], names[12], names[13]), ("grommet:2", "grommet:1", "wheel:2"))

    def test_a_part_file_carries_its_components_properties_itself(self):
        key = linked.METADATA_KEY
        d = linked.as_part_file({
            "metadata": {key: {"converter": "x"}, "part_number": "P-1"},
            "components": [{"id": 1, "metadata": {key: {"file": "shim.sldprt"}, "description": "a shim"},
                            "properties": {"Weight": "2 kg"}}],
            "occurrences": [{"id": 2}], "features": [{"id": 3, "component": 1, "type": "import"}]})
        self.assertEqual(d["features"], [{"id": 3, "type": "import"}])
        self.assertEqual((d["components"], d["occurrences"]), ([], []))
        self.assertEqual(d["metadata"], {key: {"converter": "x", "file": "shim.sldprt",
                                               "properties": {"Weight": "2 kg"}},
                                         "part_number": "P-1", "description": "a shim"})

    def test_a_ral_colour_is_read_from_a_name(self):
        self.assertEqual(linked.colour_of({"name": "Colour - RAL 1003 Signal yellow"}), "RAL 1003 Signal yellow")
        self.assertIsNone(linked.colour_of({"name": "shim"}))

    def test_properties_of_the_one_configuration_left_stand(self):
        class Sw:
            streams = {"docProps/Config-3-Properties.xml": b""}

            def xml(self, name):
                value = {"docProps/custom.xml": "of the part", "docProps/Config-3-Properties.xml": "of its size"}
                if name not in value:
                    return None
                return f'<property name="Description" pid="2"><vt:lpwstr>{value[name]}</vt:lpwstr></property>'
        design = {"components": [{"id": 1}]}
        props.apply(Sw(), design, [], linked.METADATA_KEY)
        self.assertEqual(design["components"][0]["properties"], {"Description": "of its size"})
        self.assertEqual(design["metadata"], {"description": "of its size"})


if __name__ == "__main__":
    unittest.main()
