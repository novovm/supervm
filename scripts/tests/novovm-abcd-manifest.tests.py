"""Offline schema checks. Fixture byte arrays are not approval credentials."""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import runpy
import tempfile
import unittest


script = runpy.run_path(str(Path(__file__).resolve().parents[1] / "novovm-abcd-manifest.py"))


class Manifest(unittest.TestCase):
    def setUp(self):
        run = "ab" * 16
        hosts = {}
        self.slots = []
        for i, role in enumerate("ABCD"):
            base = dict(run_id=run, chain_id=7000000000)
            hosts[role] = dict(base, host=role, platform="linux" if role == "B" else "windows",
                               test_port=45000+i, weight=1, rounds=[77, 88, 444], gate_ms=45000,
                               ready=False, source="c"*40)
            self.slots.append(dict(base, role=role, address=f"10.2.3.{i+1}:{45000+i}",
                                   validator=[i+1]*1952, transport=[i+5]*1952))
        self.plan = dict(source="c"*40, features="iroh-transport,consensus-qualification",
                         stage="staged-files-only", ready=False, qualified=False, hosts=hosts)
        key = [9]*1952
        ref = hashlib.sha256(b"uca-primary-key-ref-v2mldsa65\0"+bytes(key)).hexdigest()
        self.identity = dict(uca_id="uca:"+ref, identity_public_key=key)
        self.policy = dict(policy_version=1, quote_ttl_ms=15000, policy_source="default",
                           resolution_source="runtime_state", reserve_share_bps=7000, fee_share_bps=2000,
                           risk_buffer_share_bps=1000, min_reserve_bucket_nov=0, min_fee_bucket_nov=0,
                           min_risk_buffer_nov=1, settlement_paused=False, redeem_paused=False,
                           clearing_enabled=True, clearing_daily_nov_hard_limit=1000000,
                           clearing_require_healthy_risk_buffer=False, clearing_constrained_max_slippage_bps=500,
                           clearing_constrained_daily_usage_bps=8000, clearing_constrained_strategy="daily_volume_only",
                           mapped_asset_auto_heal_rollback_enabled=False, mapped_asset_reorg_response_policy="report_only")

    def build(self):
        return script["build"](self.plan, self.slots, self.identity, self.policy, 1797293213737, {})

    def test_shape(self):
        expected = self.build()
        self.slots.reverse()
        self.assertEqual(self.build(), expected)
        self.assertEqual(expected["accounts"], [])
        self.assertEqual(expected["identities"], [self.identity])
        genesis = expected["genesis"]
        self.assertEqual(genesis["allocations"], [])
        self.assertEqual(genesis["genesis_config_commitment"], [0]*32)
        self.assertEqual(bytes(genesis["protocol_commitment"]),
                         hashlib.sha256(b"NOVOVM/qualification/ml-dsa-65/nuap-only/v1").digest())
        self.assertEqual([v["weight"] for v in genesis["validators"]], [1]*4)
        self.assertEqual([v["public_key"][0] for v in genesis["validators"]], [1, 2, 3, 4])

    def test_invalid_slot(self):
        for field, value in (("chain_id", 8000000000), ("run_id", "00"*16), ("role", "C"),
                             ("weight", True), ("weight", 2), ("address", "10.2.3.2:45000"),
                             ("address", "10.2.3.1:45001"), ("validator", [0]*1952),
                             ("transport", [2]*1952), ("transport", [9]*1952),
                             ("transport", [False]*1952), ("validator", [256]*1952),
                             ("validator", [1]*32), ("ctl_sha256", "a"*64)):
            with self.subTest(field=field):
                self.slots[0] = dict(self.slots[0], **{field: value})
                with self.assertRaises(ValueError):
                    self.build()
                self.setUp()

    def test_domain(self):
        for chain in (6999999999, 8000000000, 91129655606029):
            for record in self.slots + list(self.plan["hosts"].values()):
                record["chain_id"] = chain
            with self.assertRaises(ValueError):
                self.build()

    def test_mismatch(self):
        for obj, field, value in ((self.identity, "uca_id", "uca:abc"), (self.policy, "policy_version", 0),
                                  (self.plan, "features", []), (self.plan["hosts"]["D"], "gate_ms", 45001)):
            previous = obj[field]
            obj[field] = value
            with self.assertRaises(ValueError):
                self.build()
            obj[field] = previous

    def test_cli(self):
        with tempfile.TemporaryDirectory() as folder, contextlib.redirect_stdout(io.StringIO()), \
                contextlib.redirect_stderr(io.StringIO()):
            def save(name, data):
                path = Path(folder) / name
                path.write_text(json.dumps(data), encoding="utf-8-sig")
                return str(path)
            plan = save("preflight.json", self.plan)
            output = Path(folder) / "manifest.json"
            args = [plan, "a"*64, "--slots", *(save(slot["role"], slot) for slot in self.slots),
                    "--identity", save("identity", self.identity), "--policy", save("policy", self.policy),
                    "--timestamp-ms", "1797293213737", "--output", str(output)]
            with self.assertRaises(SystemExit):
                script["main"](args)
            self.assertFalse(output.exists())
            args[1] = hashlib.sha256(Path(plan).read_bytes()).hexdigest()
            script["main"](args)
            self.assertEqual(json.loads(output.read_bytes()), self.build())
            with self.assertRaises(SystemExit):
                script["main"](args)
            output.write_text('{"id":1,"id":2}')
            with self.assertRaises(ValueError):
                script["read"](output)


if __name__ == "__main__":
    unittest.main()
