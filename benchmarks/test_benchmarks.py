"""Run with python3 -B -m unittest discover -s benchmarks."""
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
