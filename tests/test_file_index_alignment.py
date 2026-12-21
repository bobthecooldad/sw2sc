"""Duplicate names must retain their saved path identity."""
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from sw2sc import model, solidcraft


def test_index_prefers_saved_paths_and_rejects_ambiguous_names():
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        for folder in ("first", "second"):
            (root / folder).mkdir()
            (root / folder / "part.SLDPRT").touch()
        (root / "unique.SLDPRT").touch()
        index = solidcraft.FileIndex(tmp)
        assert index.find(r"C:\old\first\part.SLDPRT", tmp) == str(root / "first" / "part.SLDPRT")
        assert index.find(r"C:\old\second\part.SLDPRT", tmp) == str(root / "second" / "part.SLDPRT")
        assert index.find("part.SLDPRT", tmp) is None
        assert index.find(r"C:\old\missing\part.SLDPRT", tmp) is None
        assert index.find("unique.SLDPRT", tmp) == str(root / "unique.SLDPRT")


def test_document_cache_uses_resolved_paths_for_duplicate_names():
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        for folder in ("first", "second"):
            (root / folder).mkdir()
            (root / folder / "part.SLDPRT").touch()
        top_path = str(root / "assembly.SLDASM")
        ref = lambda key: model.Reference(key, key, 1, key, "", False, False, False, False, [])
        models = {
            "root": model.ModelDef("root", "root", "", "", "ASSEMBLY", None, [ref("a"), ref("b")]),
            "a": model.ModelDef("a", "a", "", r"C:\old\first\part.SLDPRT", "PART", None),
            "b": model.ModelDef("b", "b", "", r"C:\old\second\part.SLDPRT", "PART", None),
        }
        def doc(path, props=None, tree=None):
            return model.SwDocument(path, "test", "ASSEMBLY" if tree else "PART", "document", None,
                                    [], None, props or {}, [], tree, [])
        docs = {top_path: doc(top_path, tree=model.Tree(models, "root"))}
        for folder, value in (("first", "A"), ("second", "B")):
            path = str(root / folder / "part.SLDPRT")
            docs[path] = doc(path, {"Part Number": value})
        with patch.object(model, "load", side_effect=lambda path: docs[path]) as load:
            design, _ = solidcraft.convert(top_path, with_geometry=False)
        assert load.call_count == 3
        assert [c["metadata"]["part_number"] for c in design["components"]] == ["A", "B"]
