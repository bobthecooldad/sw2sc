import unittest

from sw2sc.features import Feature, _standalone_import


def feature(kind, body=None):
    return Feature(kind, kind, 0, "", import_body=body)


class StandaloneImportTests(unittest.TestCase):
    def test_only_unmodified_single_import_can_use_partition(self):
        imported = feature("import")
        self.assertIs(_standalone_import([feature("plane"), imported, feature("sketch")]), imported)
        self.assertIsNone(_standalone_import([imported, feature("cut")]))
        self.assertIsNone(_standalone_import([feature("boss"), imported]))
        self.assertIsNone(_standalone_import([imported, feature("split")]))
        self.assertIsNone(_standalone_import([imported, feature("import", b"local")]))
        self.assertIsNone(_standalone_import([feature("import", b"local")]))
