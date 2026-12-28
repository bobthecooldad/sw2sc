"""The linked assembly import: the plan, the matching and what is counted (no SolidCraft)."""
import json
import os
import tempfile
import unittest

from sw2sc import linked, model, solidcraft


def at(x):
    """A placement's 16 numbers: the axes, then the offset in metres."""
    return [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, 0, 0, 1]


def inst(name, number, ref, transform, hidden=False):
    return model.Reference("", name, number, ref, "", False, hidden, False, False, transform)


def definition(mid, file, configuration, refs=()):
    kind = "ASSEMBLY" if file.lower().endswith("sldasm") else "PART"
    return model.ModelDef(mid, file, configuration, "X:\\work\\" + file, kind, None, list(refs))


def tree(*models):
    return model.Tree({m.id: m for m in models}, models[0].id)


def machine():
    """A frame placed once and a wheel placed twice, both with grommets."""
    return tree(
        definition("1", "machine.sldasm", "Default", [inst("wheel", 1, "2", at(0.1)), inst("wheel", 2, "2", at(0.2)),
                                                      inst("shim", 1, "3", at(0.0)), inst("grommet", 1, "5", at(0.0))]),
        definition("2", "wheel.sldasm", "Default", [inst("grommet", 1, "4", at(0.0), hidden=True),
                                                    inst("grommet", 2, "4", at(0.3))]),
        definition("3", "shim.sldprt", "Default"),
        definition("4", "grommet.sldprt", "grommet M8"),
        definition("5", "grommet.sldprt", "wide"))


def found(path):
    return linked.basename(path)


def listed(names, solids):
    return lambda _: linked.Configs([(n, i) for i, n in enumerate(names)], list(solids))


SIZES = ["Default", "grommet M8", "wide"]


def writer(plan, parts):
    runner = linked.Runner("", os.path.join(tempfile.gettempdir(), "none"))
    return linked.Writer(plan, ".", runner, parts, linked.Options())


class PlanTests(unittest.TestCase):
    def test_configuration_solid_is_found_by_name(self):
        part = linked.Configs([("short", 45), ("long", 38)], [38, 45])
        self.assertEqual((part.solid_for("short"), part.solid_for("long")), (45, 38))
        part = linked.Configs([("a", 0), ("b", 1)], [0])
        self.assertEqual((part.solid_for("a"), part.solid_for("b"), part.solid_for("c")), (0, None, None))
        self.assertEqual(linked.Configs([("renamed", 0)], [0]).solid_for("old"), 0)
        self.assertIsNone(linked.Configs([], [0, 1]).solid_for("a"))

    def test_solid_of_another_size_does_not_fit_the_saved_box(self):
        saved = [-2, -2, 0, 2, 2, 8]
        self.assertTrue(linked._fits([-2.1, -2, 0, 2, 2, 8.1], saved))
        self.assertFalse(linked._fits([-2, -2, 0, 2, 2, 46], saved))
        self.assertFalse(linked._fits([-2, -2, 0, 2, 2, 6], saved))

    def test_each_file_is_written_once_and_children_come_first(self):
        p = linked.plan(machine(), found, listed(SIZES, [0, 1, 2]))
        self.assertEqual(sorted(d.out for d in p.parts), ["grommet M8.scprt", "grommet [wide].scprt", "shim.scprt"])
        self.assertEqual([a.doc.out for a in p.assemblies], ["wheel.scasm", "machine.scasm"])
        self.assertEqual([c.name for c in p.assemblies[1].children], ["wheel:1", "wheel:2", "shim:1", "grommet:1"])
        self.assertEqual(p.assemblies[1].children[0].transform[3], [100.0, 0.0, 0.0, 1.0])
        self.assertEqual([c.hidden for c in p.assemblies[0].children], [True, False])
        self.assertEqual((p.notes, linked.placements(p)), ([], 8))

    def test_configurations_without_a_solid_share_the_files_first(self):
        p = linked.plan(machine(), found, listed(SIZES, [0]))
        self.assertEqual(sorted(d.out for d in p.parts), ["grommet.scprt", "shim.scprt"])
        grommet = next(d for d in p.parts if d.name == "grommet")
        self.assertTrue(grommet.undetermined and grommet.solid_of is None)
        self.assertEqual(p.notes[0][0], "One solid for several configurations")

    def test_what_cannot_be_placed_is_said(self):
        mirrored = at(0.0)
        mirrored[0] = -1
        t = tree(definition("1", "top.sldasm", "Default", [inst("sub", 1, "2", at(0.0)), inst("shim", 1, "3", mirrored),
                                                           inst("gone", 1, "9", at(0.0)), inst("lost", 1, "4", at(0.0))]),
                 definition("2", "sub.sldasm", "Default", [inst("top", 1, "1", at(0.0)), inst("sub", 1, "2", at(0.0))]),
                 definition("3", "shim.sldprt", "Default"), definition("4", "lost.sldprt", "Default"))
        p = linked.plan(t, lambda f: None if "lost" in f else linked.basename(f), listed(["Default"], [0]))
        self.assertEqual([(w, s) for w, s, _ in p.notes],
                         [("Not placed", "top:1 in sub"), ("Not placed", "sub:1 in sub"), ("Not placed", "shim:1 in top"),
                          ("Not placed", "gone:1 in top"), ("Part not found", "lost")])

    def test_file_names_suit_every_system(self):
        for given, want in (('a/b: "c"?', "a_b_ _c__"), (" shim. ", "shim"), ("con", "_con"),
                            ("COM1.x", "_COM1.x"), ("...", "unnamed"), ("Träger 2", "Träger 2")):
            self.assertEqual(linked.file_name(given), want)

    def test_files_are_found_at_the_saved_path_then_by_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            for rel in ("maker/a.sldprt", "a.sldprt", "deep/er/b.sldprt"):
                path = os.path.join(tmp, rel)
                os.makedirs(os.path.dirname(path), exist_ok=True)
                open(path, "w").close()
            files = linked.Files(tmp)
            root = "D:\\work\\top.sldasm"
            self.assertEqual(files.find(root, "E:\\bought\\maker\\a.sldprt"), os.path.join(tmp, "maker", "a.sldprt"))
            self.assertEqual(files.find(root, "E:\\x\\A.SLDPRT"), os.path.join(tmp, "a.sldprt"))
            self.assertEqual(files.find(root, "E:\\x\\b.sldprt"), os.path.join(tmp, "deep", "er", "b.sldprt"))
            self.assertIsNone(files.find(root, "E:\\x\\c.sldprt"))


class WriterTests(unittest.TestCase):
    def test_placements_are_matched_by_part_and_place(self):
        p, q = solidcraft._matrix(at(0.0)), solidcraft._matrix(at(0.5))
        self.assertEqual(linked.matched([("grommet", p), ("grommet", q), ("grommet", q), ("bolt", p)],
                                        [("grommet", q), ("grommet (2)", p), ("grommets", q), ("bolt", q)]),
                         [1, 0, None, None])
        self.assertEqual(linked.row_major(q), [1, 0, 0, 500, 0, 1, 0, 0, 0, 0, 1, 0])

    def test_missing_and_unplaceable_parts_stay_in_the_count(self):
        mirrored = at(0.0)
        mirrored[0] = -1
        t = tree(definition("1", "top.sldasm", "Default", [inst("shim", 1, "2", at(0.0)), inst("shim", 2, "2", mirrored),
                                                           inst("gone", 1, "9", at(0.0)), inst("lost", 1, "3", at(0.0))]),
                 definition("2", "shim.sldprt", "Default"), definition("3", "lost.sldprt", "Default"))
        plan = linked.plan(t, lambda f: None if "lost" in f else linked.basename(f), listed(["Default"], [0]))
        parts = [linked.PartDone(bodies=int(d.source is not None)) for d in plan.parts]
        listing = {"components": [{"id": 0, "children": [{"component": 1, "transform": solidcraft._matrix(at(0.0))}]},
                                  {"id": 1, "name": "shim", "bodies": ["a"]}]}
        out = linked.Outcome()
        writer(plan, parts).compare(listing, [True], out)
        self.assertEqual((out.placements, out.matching), (4, 1))

    def test_hidden_placements_are_found_at_every_depth(self):
        plan = linked.plan(machine(), found, listed(SIZES, [0, 1, 2]))
        parts = [linked.PartDone(bodies=1) for _ in plan.parts]
        p0, p1, p2, p3 = (solidcraft._matrix(at(x)) for x in (0.0, 0.1, 0.2, 0.3))
        occ = lambda i, c, parent, name, m: dict(id=i, component=c, parent=parent, name=name, transform=m)
        d = {"components": [{"id": 1, "name": "wheel"}, {"id": 2, "name": "grommet M8"}, {"id": 3, "name": "shim"},
                            {"id": 4, "name": "grommet [wide]"}],
             "occurrences": [occ(10, 1, 0, "wheel:1", p1), occ(11, 2, 1, "grommet M8:1", p3),
                             occ(12, 2, 1, "grommet M8:2", p0), occ(13, 1, 0, "wheel:2", p2),
                             occ(14, 3, 0, "shim:1", p0), occ(15, 4, 0, "grommet:1", p0)]}
        names, hidden = {}, []
        writer(plan, parts).below(d, 0, plan.assemblies[1], [10, 13, 14, 15], [True, True], [], names, hidden)
        self.assertEqual(hidden, [[10, 12], [13, 12]])
        self.assertEqual((names[11], names[12], names[13]), ("grommet:2", "grommet:1", "wheel:2"))

    def test_part_file_carries_its_component_properties_itself(self):
        d = linked.as_part_file({
            "name": "shim", "metadata": {"io.sw2sc.solidworks": {"converter": "x", "configuration": "A"}, "part_number": "P-1"},
            "components": [{"id": 1, "metadata": {"io.sw2sc.solidworks": {"file": "shim.sldprt", "configuration": ""},
                                                  "description": "a shim"}, "properties": {"Weight": "2 kg"}}],
            "occurrences": [{"id": 2}], "features": [{"id": 3, "component": 1, "type": "import"}]})
        self.assertEqual((d["features"], d["components"], d["occurrences"]), ([{"id": 3, "type": "import"}], [], []))
        self.assertEqual(d["metadata"]["io.sw2sc.solidworks"],
                         {"converter": "x", "configuration": "A", "file": "shim.sldprt", "properties": {"Weight": "2 kg"}})
        self.assertEqual(d["metadata"]["description"], "a shim")

    def test_a_saved_design_is_read_and_written_as_it_was(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "a.scasm")
            linked.write_design(path, [("document.json", b"{}"), ("other", b"x")], {"name": "a"})
            with open(path, "rb") as fh:
                entries, design = linked.read_design(fh.read())
            self.assertEqual((design, dict(entries)["other"]), ({"name": "a"}, b"x"))
            self.assertEqual(linked.read_design(json.dumps({"a": 1}).encode()), (None, {"a": 1}))


if __name__ == "__main__":
    unittest.main()
