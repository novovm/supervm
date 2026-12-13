"""Offline log validation only, using the two archived four-host runs."""
import shutil
import tempfile
import unittest
from pathlib import Path
from compare_round_pair import run

LOGS = Path(__file__).resolve().parent / 'round-pair'


class PairTest(unittest.TestCase):
    def test_real_pair(self):
        data = run(LOGS, 1797182424)
        for label, rounds, count in [(8, 50, 81), (9, 210, 241)]:
            for seat in data[label]['seats']:
                self.assertEqual(seat['online']['counter'], rounds)
                self.assertEqual(seat['prep']['counter'], 30)
                self.assertEqual(seat['counter'], count)

    def test_tamper(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = shutil.copytree(LOGS, Path(tmp)/'pair')
            path = dest/'P3-8.log'
            text = path.read_text()
            for old, new in [('df5b6f6e', 'df5b6f6d'), ('admission=false', 'admission=true'),
                             ('1797182424', '1797182559'), ('P3', 'P2'), ('11.2281', '11.2282'),
                             ('bit=1', 'bit=0'), ('signatures=0', 'signatures=1')]:
                self.assertIn(old, text)
                path.write_text(text.replace(old, new))
                with self.assertRaises(ValueError):
                    run(dest, 1797182424)
