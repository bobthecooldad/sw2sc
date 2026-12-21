import subprocess
import sys


def test_writer_and_reader_import_in_either_order():
    for imports in (
        "import sw2sc.design; import sw2sc.features",
        "import sw2sc.features; import sw2sc.design",
        "from sw2sc.features import sketch_feature; import sw2sc.design",
    ):
        code = imports + "; from sw2sc import features, design; assert features.sketch_feature is design.sketch_feature"
        subprocess.run([sys.executable, "-c", code], check=True)


def test_reader_wildcard_keeps_writer_exports():
    code = ("import sw2sc.design; namespace = {}; "
            "exec('from sw2sc.features import *', namespace); "
            "from sw2sc import design; assert namespace['sketch_feature'] is design.sketch_feature")
    subprocess.run([sys.executable, "-c", code], check=True)
