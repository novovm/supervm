"""Parser fixtures only. No evidence of a network run."""
import unittest
from compare_arithmetic_logs import compare


def fixture(seat):
    return "".join(
        f"ARITH_ONLY ready P{seat} case={case} start={100+i*30} no_admission=true\n"
        f"ARITH_ONLY P{seat} case={case} bit={bit} elapsed_s=1.000 signatures=0 admission=false\n"
        for i, (case, bit) in enumerate(zip(("valid", "excess", "mirror", "shift"), (1, 0, 0, 0)))
    ).encode()


class Reports(unittest.TestCase):
    def test_windows(self):
        logs = list(map(fixture, range(4)))
        self.assertEqual(compare(logs, 100, 30)["valid"], 1)
        for bad in [logs[:3], logs + logs[:1], logs[:3] + logs[:1]]:
            with self.assertRaises(ValueError):
                compare(bad, 100, 30)
        for a, b in [(b"130", b"131"), (b"bit=0", b"bit=1"), (b"1.000", b"21.000"),
                     (b"signatures=0", b"signatures=1"), (b"false", b"true")]:
            with self.assertRaises(ValueError):
                compare([logs[0].replace(a, b)] + logs[1:], 100, 30)
