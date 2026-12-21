import contextlib
import io
import json
import os
import tempfile
import unittest
from unittest.mock import patch

from tools import rebuild_set


class RebuildComparisonTests(unittest.TestCase):
    def test_distinguishes_paths_with_the_same_filename(self):
        first = os.path.join("first", "part.sldprt")
        second = os.path.join("second", "part.sldprt")
        before = [{"file": first, "match": True}, {"file": second, "match": False}]
        after = [{"file": first, "match": False}, {"file": second, "match": True}]
        lost, gained, unverified = rebuild_set.compare_results(before, after)
        self.assertEqual(lost, [os.path.normcase(os.path.abspath(first))])
        self.assertEqual(gained, [os.path.normcase(os.path.abspath(second))])
        self.assertEqual(unverified, [])

    def test_incomplete_checks_are_unverified(self):
        before = [{"file": name, "match": True} for name in ("a", "b", "c")]
        after = [{"file": "a", "error": "timeout"}, {"file": "b", "status": "no solid", "match": False}]
        lost, gained, unverified = rebuild_set.compare_results(before, after)
        self.assertEqual((lost, gained), ([], []))
        self.assertEqual(len(unverified), 3)

    def test_timeout_still_writes_results_and_fails_baseline_check(self):
        with tempfile.TemporaryDirectory() as tmp:
            baseline = os.path.join(tmp, "before.json")
            output = os.path.join(tmp, "after.json")
            path = os.path.join(tmp, "part.sldprt")
            with open(baseline, "w", encoding="utf-8") as fh:
                json.dump([{"file": path, "match": True}], fh)
            results = [{"file": path, "error": "timeout", "seconds": 2}]
            with patch.object(rebuild_set, "run_parts", return_value=(results, 1)), contextlib.redirect_stdout(io.StringIO()) as stdout:
                status = rebuild_set.main([path, "--out", output, "--baseline", baseline])
            self.assertEqual(status, 1)
            self.assertIn("1 unverified", stdout.getvalue())
            with open(output, encoding="utf-8") as fh:
                self.assertEqual(json.load(fh), results)


if __name__ == "__main__":
    unittest.main()
