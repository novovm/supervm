"""Schema-only fixtures, never qualification data. Run python -B scripts/tests/novovm-abcd-metrics.tests.py."""
import hashlib
import json
from pathlib import Path
import runpy
import unittest

measure = runpy.run_path(str(Path(__file__).resolve().parents[1] / "novovm-abcd-metrics.py"))["measure"]


def fixture(i, height):
    raw = f"{i:064x}"
    domain = dict(scope="native_sdk_operator_v1", chain_id=7000000001, genesis=[1]*32, protocol=[2]*32)
    point = dict(height=height, block_hash=[height]*32)
    delivery = dict(kind="transport_delivery_only", finalized=False, retain_signed_input=True,
                    rows=1, object_id=[i]*32)
    status = dict(kind="node_observation", independently_verified_finality=False,
                  answer={"UcaRegistration": {"Finalized": point}})
    proof = dict(kind="certified_registration_state", independently_verified_finality=True,
                 success=True, request_sha256=raw, chain_id=domain["chain_id"],
                 genesis=domain["genesis"], height=height, block_hash="0x"+bytes(point["block_hash"]).hex(),
                 state_root="0x"+"b"*64, semantic_version=1)
    return dict(run_id="a"*32, source="b"*40, profile_sha256="f"*64, clock_id="test",
                request_sha256=raw, submitted_ns=i*100, receipt_ns=1000+i*500, verified_ns=2000+i*500,
                submit=dict(domain, result=delivery), receipt=dict(domain, result=status), verification=proof)


class Metrics(unittest.TestCase):
    def setUp(self):
        self.a, self.b = fixture(1, 5), fixture(2, 6)
        self.rows = [self.a, self.b]
        self.plan = dict(run_id="a"*32, source="b"*40, profile_sha256="f"*64, clock_id="test",
                         chain_id=7000000001, genesis=[1]*32, protocol=[2]*32,
                         requests={r["request_sha256"]: "NUIR" for r in self.rows})

    def report(self, observations=False, pin=None):
        raw = json.dumps(self.plan).encode()
        return measure(raw, pin or hashlib.sha256(raw).hexdigest(),
                       map(json.dumps, self.rows), observations)

    def test_two_clocks_are_not_combined_as_latencies(self):
        report = self.report()
        self.assertFalse(report["cryptography_checked_by_script"])
        self.assertEqual(report["adjacent_first_receipt_intervals_ns"], [500])
        group = report["by_business"]["NUIR"]
        self.assertEqual(group["receipt"]["tps"], 2e9/1900)
        self.assertEqual(group["independent_verification"]["tps"], 2e9/2900)
        self.assertEqual(group["independent_verification"]["max_ns"], 2800)
        self.assertTrue(group["all_individually_under_45s"])

    def test_strict_boundary(self):
        self.b["verified_ns"] = self.b["submitted_ns"] + 45_000_000_000
        self.assertFalse(self.report()["by_business"]["NUIR"]["all_individually_under_45s"])

    def test_missing_duplicate_wrong_pin(self):
        with self.assertRaises(ValueError):
            self.report(pin="0"*64)
        self.rows.pop()
        with self.assertRaises(ValueError):
            self.report()
        self.rows.append(self.a)
        with self.assertRaises(ValueError):
            self.report()

    def test_reject_bad_fields(self):
        for obj, field, invalid in [
            (self.b, "profile_sha256", "d"*64), (self.b, "clock_id", "other"),
            (self.b, "source", "c"*40), (self.b, "run_id", "d"*32),
            (self.b, "receipt_ns", 0), (self.b, "verified_ns", True),
            (self.b["receipt"], "chain_id", 7000000002), (self.b["submit"], "genesis", [3]*32),
            (self.b["receipt"], "protocol", [4]*32),
            (self.b["submit"]["result"], "object_id", [1]*32),
            (self.b["submit"]["result"], "finalized", True),
            (self.b["receipt"]["result"]["answer"], "UcaRegistration", "Received"),
            (self.b["verification"], "request_sha256", self.a["request_sha256"]),
            (self.b["verification"], "chain_id", 7000000003),
            (self.b["verification"], "independently_verified_finality", 1),
            (self.b["verification"], "block_hash", "0x"+"a"*64),
            (self.b["verification"], "success", False),
            (self.b["verification"], "kind", "verified cold archive"),
        ]:
            with self.subTest(field=field):
                old = obj.pop(field)
                with self.assertRaises(ValueError):
                    self.report()
                obj[field] = invalid
                with self.assertRaises(ValueError):
                    self.report()
                obj[field] = old

    def test_heights(self):
        self.rows[1] = fixture(2, 7)
        with self.assertRaises(ValueError):
            self.report()
        self.rows[1] = fixture(2, 5)
        self.assertEqual(self.report()["adjacent_first_receipt_intervals_ns"], [])
        self.rows[1]["verification"]["state_root"] = "0x"+"a"*64
        with self.assertRaises(ValueError):
            self.report()

    def test_nuap_observed_only(self):
        self.plan["requests"][self.b["request_sha256"]] = "NUAP"
        self.b["command_id"] = "07"*32
        point = self.b["receipt"]["result"]["answer"].pop("UcaRegistration")["Finalized"]
        point.update(state_root=[9]*32, receipt=dict(command_id=[7]*32, previous_revision=0,
                                                   revision=1, revoked=False, grant_id=[3]*32,
                                                   issuer_key_ref=[4]*32, not_before_height=1,
                                                   expires_at_height=100))
        self.b["receipt"]["result"]["answer"]["UcaApplicationCommand"] = {"Finalized": point}
        with self.assertRaises(ValueError):
            self.report()
        del self.b["verification"]
        groups = self.report(True)["by_business"]
        self.assertEqual(set(groups), {"NUAP", "NUIR"})
        for group in groups.values():
            self.assertEqual(set(group), {"count", "receipt"})
            self.assertEqual(group["count"], 1)
        self.b["command_id"] = "01"*32
        with self.assertRaises(ValueError):
            self.report(True)


if __name__ == "__main__":
    unittest.main()
