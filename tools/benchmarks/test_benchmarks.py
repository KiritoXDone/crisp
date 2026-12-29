"""Run with python3 -B -m unittest discover -s tools/benchmarks."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import handoff
import suite


class DescriptorTests(unittest.TestCase):
    def test_stabilize_then_reject_growth_in_either_process(self):
        with patch.object(handoff.time, "sleep"), patch.object(
                handoff, "descriptor_count", side_effect=[8, 4, 7, 4, 7, 4]):
            self.assertEqual(handoff.settled_descriptors(1, 2), (7, 4))
        handoff.check_descriptors((7, 4), (7, 4))
        for final in [(10, 3), (6, 5)]:
            text = f"agent/UI open FDs after 1 and 100 captures: (7, 4) -> {final}"
            counts = suite.descriptor_counts(text)
            self.assertEqual(counts["final"], final)
            with self.assertRaises(RuntimeError):
                handoff.check_descriptors(counts["first"], counts["final"])

    def test_unstable_or_missing_samples_fail_closed(self):
        with patch.object(handoff.time, "sleep"), patch.object(
                handoff, "descriptor_count", side_effect=range(1, 11)):
            with self.assertRaises(RuntimeError):
                handoff.settled_descriptors(1, 2)
        with patch.object(handoff, "output", return_value="p12\nfcwd\nftxt"):
            with self.assertRaises(RuntimeError):
                handoff.descriptor_count(12)
        with self.assertRaises(ValueError):
            suite.descriptor_counts("agent/UI open FDs after 1 and 100 captures: unknown")


class ReportTests(unittest.TestCase):
    def test_update_only_marked_section_and_reject_broken_markers(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "REPORT.md"
            prefix = b"intro\r\n" + suite.MACOS_START.encode()
            suffix = suite.MACOS_END.encode() + b"\r\n## Linux ARM64 VM measurements\r\n"
            path.write_bytes(prefix + b"\nold\n" + suffix)
            suite.update_report(path, "new\n")
            self.assertEqual(path.read_bytes(), prefix + b"\n\nnew\n\n" + suffix)
            for broken in [prefix, suffix, suffix + prefix, prefix + suffix * 2]:
                path.write_bytes(broken)
                with self.assertRaises(ValueError):
                    suite.update_report(path, "oops")
                self.assertEqual(path.read_bytes(), broken)
