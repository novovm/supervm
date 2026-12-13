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

    def test_result_consistency_only(self):
        def record(i):
            rows = []
            for j, name in enumerate(("valid", "excess", "mirror", "shift", "digest", "absent")):
                rows.append(f"ARITH_ONLY ready P{i} case={name} start={100+40*j} no_admission=true")
                if name == "absent":
                    rows.append("ARITH_ONLY P3 deliberately absent admission=false" if i == 3 else
                                f"ARITH_ONLY P{i} absent timeout no_result admission=false")
                    break
                rows.append(f"RESULT {name} {j:064x}")
                rows.append(f"ARITH_ONLY P{i} case={name} bit={int(j==0)} elapsed_s=1.000 signatures=0 admission=false")
            return "\n".join(rows).encode()
        logs = list(map(record, range(4)))
        self.assertEqual(compare(logs, 100, 40)["digest"], 1)
        for before, after in [(b"valid 0", b"valid 1"), (b"bit=1", b"bit=0"),
                              (b"no_result", b"result"), (b"start=100", b"start=110")]:
            with self.assertRaises(ValueError):
                compare([logs[0].replace(before, after)] + logs[1:], 100, 40)

    def test_interrupted(self):
        logs = []
        for seat in range(4):
            head = f"ARITH_ONLY ready P{seat} case=interrupted start=100 no_admission=true"
            body = ("INTERRUPTED P3 peers=3 lo_bytes=140000 no_result admission=false" if seat == 3 else
                    f"ARITH_ONLY P{seat} interrupted aborted rc=1 admission=false")
            logs.append((head + "\n" + body).encode())
        self.assertEqual(compare(logs, 100, 130)["interrupted"], "no output")
        for bad in (logs[3].replace(b"140000", b"0"), logs[3].replace(b"peers=3", b"peers=2"),
                    logs[3]+b"\njoint 1"):
            with self.assertRaises(ValueError):
                compare(logs[:3]+[bad], 100, 130)
