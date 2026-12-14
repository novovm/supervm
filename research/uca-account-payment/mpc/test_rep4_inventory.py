"""Inventory format vectors. No nodes, key material or executable plan."""
import json
import unittest
from hashlib import sha256

from preflight_rep4_inventory import LOCAL, SHARED, SUITES, program_pin, review


def h(label):
    return sha256(label.encode()).hexdigest()


def dump(value):
    return json.dumps(value, sort_keys=True).encode()


def inventory(frame="AONK1306", edit=None):
    peers = "".join(f"192.168.240.{i}:20000\n" for i in range(1, 5)).encode()
    common = {k: h(k) for k in SHARED}
    depth, context = SUITES[frame]
    common.update(program=program_pin(), peers=sha256(peers).hexdigest(), frame=frame,
                  mode="U32Q-unsigned-only", depth=depth, context=context)
    seats = [{k: h(f"{i}{k}") for k in LOCAL} for i in range(4)]
    plan = dict(common=common, seats=seats, from_utc=1, until_utc=2, lab_subnet="192.168.240.0/28")
    if edit:
        edit(plan)
    raw = dump(plan)
    pin = sha256(raw).hexdigest()
    exports = [dump(dict(party=i, plan=pin, local=seats[i], common=common,
                         endpoint=sha256(ep).hexdigest(), mirror=seats[(i+1) % 4]["payment_pin"],
                         trust=[s["tls_cert"] for s in seats])) for i, ep in enumerate(peers.splitlines())]
    return raw, pin, peers, exports, 1


class Inventory(unittest.TestCase):
    def test_both_explicit_suites(self):
        for frame in SUITES:
            review(*inventory(frame))

    def test_time_and_order(self):
        raw, pin, peers, reports, _ = inventory()
        for now in (0, 2):
            self.assertRaises(ValueError, review, raw, pin, peers, reports, now)
        self.assertRaises(ValueError, review, raw, h("unapproved"), peers, reports, 1)
        self.assertRaises(ValueError, review, raw, pin, peers, reports[::-1], 1)
        self.assertRaises(ValueError, review, raw, pin, peers, reports[:-1], 1)
        self.assertRaises(ValueError, review, raw, pin, peers[::-1], reports, 1)

    def test_role_substitution(self):
        for i in range(4):
            for name in (*SHARED, "endpoint", "mirror", "plan", "party", "trust", "local"):
                with self.subTest(party=i, field=name):
                    args = inventory()
                    report = json.loads(args[3][i])
                    scope = report["common"] if name in SHARED else report
                    scope[name] = h("altered")
                    args[3][i] = dump(report)
                    self.assertRaises(ValueError, review, *args)

    def test_identical_bad_inventory(self):
        for item in LOCAL:
            def duplicate(plan):
                plan["seats"][3][item] = plan["seats"][0][item]
            self.assertRaises(ValueError, review, *inventory(edit=duplicate))
        for name, value in [("depth", 5), ("context", SUITES["AONK1302"][1]),
                            ("frame", "AONK1301"), ("mode", "qualify"),
                            ("session", "0"*64), ("program", h("other"))]:
            self.assertRaises(ValueError, review, *inventory(edit=lambda p: p["common"].update({name:value})))

    def test_strict_schema(self):
        args = inventory()
        args[3][0] = b'{"party":0,' + args[3][0][1:]
        self.assertRaises(ValueError, review, *args)
        self.assertRaises(ValueError, review, *inventory(edit=lambda p: p.update(extra=0)))


if __name__ == "__main__":
    unittest.main()
