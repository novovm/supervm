"""Regress the measured metadata only. Does not start a party or open sockets."""
from pathlib import Path
import shutil
import tempfile
import unittest

from compare_stages import links, link_samples, profile

DIR = Path(__file__).resolve().parent / 'stage-pair'


class Stages(unittest.TestCase):
    def test_profiles(self):
        self.assertEqual(len(link_samples(DIR)), 10)
        with self.assertRaises(ValueError):
            links(DIR)
        for label, epoch, expected in [(10, 1797185075, 81), (11, 1797185205, 53)]:
            rows = profile(DIR, label, epoch)
            self.assertEqual([r['counter'] for r in rows], [expected]*4)
            for r in rows:
                self.assertGreater(r['internal_setup_s'], 0)
                self.assertAlmostEqual(r['through_setup_s'] + r['tape_s'] +
                                       r['threads_end_s'] + r['to_summary_s'] +
                                       r['global_stats_s'] + r['after_stats_s'],
                                       r['exit_s'], places=5)

    def test_missing_and_repeated_directions(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = shutil.copytree(DIR, Path(tmp)/'pair')
            path = dest/'P3-links.log'
            data = path.read_text()
            for change in ['', data+data, data.replace('LINK 3', 'LINK 1')]:
                path.write_text(change)
                with self.assertRaises(ValueError):
                    links(dest)

    def test_bad_marks(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = shutil.copytree(DIR, Path(tmp)/'pair')
            path = dest/'P3-10.log'
            data = path.read_text()
            for a, b in [('MARKS', 'REPLAY'), ('setup_end=', 'setup_end=999'),
                         ('signatures=0', 'signatures=1'), ('bit=1', 'bit=0'),
                         ('Passing around ', 'Passing around 99')]:
                self.assertIn(a, data)
                path.write_text(data.replace(a, b))
                with self.assertRaises(ValueError):
                    profile(dest, 10, 1797185075)
