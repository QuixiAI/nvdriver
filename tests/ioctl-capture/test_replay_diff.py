"""CPU-only regressions for replay comparison and baseline publication."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

TOOL = Path(__file__).resolve().parents[2] / "tools/ioctl_capture/replay_diff.py"
sys.path.insert(0, str(TOOL.parent))
import replay_diff


class ReplayDiffTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.golden = self.root / "golden.json"
        self.baseline = self.root / "baseline.json"
        self.trace = self.root / "sample.jsonl"
        self.record = {"out": "", "nr": "0x1", "dev": "/dev/nvidia-uvm", "rc": 0}
        self.step = replay_diff.step_of(self.record)
        self.golden.write_text(json.dumps({"workloads": {"sample": [self.step]}}))

    def compare(self, *args):
        return subprocess.run([sys.executable, str(TOOL), "diff", str(self.golden), "sample",
                               str(self.trace), *args], capture_output=True, text=True, timeout=10)

    def test_baseline_counts_each_repeated_divergence(self):
        flag = ["--baseline", str(self.baseline)]
        self.trace.write_text((json.dumps(self.record) + "\n") * 2)
        first = self.compare(*flag, "--update-baseline")
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual(len(json.loads(self.baseline.read_text())), 1)
        self.trace.write_text((json.dumps(self.record) + "\n") * 3)
        repeated = self.compare(*flag)
        self.assertEqual(repeated.returncode, 1, repeated.stderr)
        self.assertIn("(new 1, fixed 0)", repeated.stdout)

    def test_first_compare_handles_an_absent_baseline(self):
        self.trace.write_text(json.dumps(self.record) + "\n")
        first = self.compare("--baseline", str(self.baseline))
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertFalse(self.baseline.exists())

    def test_invalid_or_empty_capture_preserves_the_baseline(self):
        self.baseline.write_text('["previous"]')
        for trace, reason in (("", "trace contains no records"), ("{broken\n", "invalid trace record")):
            with self.subTest(trace=trace):
                self.trace.write_text(trace)
                result = self.compare("--baseline", str(self.baseline), "--update-baseline")
                self.assertEqual(result.returncode, 2)
                self.assertIn(reason, result.stderr)
                self.assertEqual(self.baseline.read_text(), '["previous"]')

    def test_atomic_write_preserves_prior_baseline_on_serialization_error(self):
        self.baseline.write_text('["previous"]')
        with patch.object(replay_diff.json, "dump", side_effect=OSError("simulated full disk")):
            with self.assertRaises(OSError):
                replay_diff.replace_json(self.baseline, ["replacement"])
        self.assertEqual(self.baseline.read_text(), '["previous"]')
        self.assertEqual(list(self.root.glob(".baseline.json.*")), [])

    def test_equal_keys_skip_alignment_without_losing_status_checks(self):
        candidate = dict(self.step, status="errno5")
        with patch.object(replay_diff.difflib, "SequenceMatcher", side_effect=AssertionError):
            issues = replay_diff.diff_workload("sample", [self.step] * 4, [candidate] * 4)
        self.assertEqual(len(issues), 4)
        self.assertIn("ours status=errno5", issues[0])


if __name__ == "__main__":
    unittest.main()
