"""Offline only. No keys, network, nodes or invocation of the MPC player."""
from copy import deepcopy
from hashlib import sha256
from unittest.mock import patch
import lab_scope
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from lab_scope import match
from test_rep4_inventory import inventory, h


class Scope(unittest.TestCase):
    def test_binding(self):
        plan = json.loads(inventory()[0])
        for party, seat in enumerate(plan["seats"]):
            args = [plan, party, seat["domain"], plan["common"], seat,
                    plan["seats"][(party+1) % 4]["payment_pin"],
                    [s["tls_cert"] for s in plan["seats"]]]
            match(*args)
            for idx in [1, 2, 3, 4, 5, 6]:
                bad = deepcopy(args)
                bad[idx] = (party + 1) % 4 if idx == 1 else h("different")
                self.assertRaises(ValueError, match, *bad)

    @unittest.skipUnless(sys.platform == 'linux', 'Linux ownership and modes')
    def test_local_inventory_mapping(self):
        # Offline schema vectors only. No credential, endpoint, key or share files.
        raw, _, peers, exports, _ = inventory()
        plan = json.loads(raw)
        shared = plan["common"]
        seats = plan["seats"]
        sid = h("session-vector")
        with TemporaryDirectory() as tmp:
            node = Path(tmp).resolve() / "rep4-party-0"
            for folder in (node, node/"lab", node/"reviewed", node/"sessions",
                           node/"sessions"/sid, node/"Player-Data"):
                folder.mkdir(mode=0o700)
            data = {"peers.txt": peers}
            for field, filename, size in (
                    ("rules", "uca32-parent-rules.bin", 72), ("parent", "parent.bin", 64),
                    ("chain", "chain.bin", 52), ("roster", "roster.bin", 7808),
                    ("statement", "statement.bin", 340), ("binding", sid + ".binding", 384)):
                data[filename] = bytes(size)
                shared[field] = sha256(data[filename]).hexdigest()
            shared["session"] = sha256(bytes.fromhex(sid)).hexdigest()
            for i in range(4):
                data[f"P{i}.pem"] = f"format-only-{i}".encode()
                seats[i]["tls_cert"] = sha256(data[f"P{i}.pem"]).hexdigest()
            data[sid] = bytes(340) + bytes.fromhex(seats[0]["state_pin"] + seats[0]["payment_pin"])
            data[sid + ".mirror"] = bytes.fromhex(seats[1]["payment_pin"])
            data[sid + ".approval"] = b"format-only"
            seats[0]["approval_file"] = sha256(data[sid + ".approval"]).hexdigest()
            plan["until_utc"] = 20
            data["plan.json"] = json.dumps(plan).encode()
            pin = sha256(data["plan.json"]).hexdigest()
            for i, raw in enumerate(exports):
                item = json.loads(raw)
                item.update(common=shared, local=seats[i], plan=pin, trust=[s["tls_cert"] for s in seats])
                data[f"report-{i}.json"] = json.dumps(item).encode()
            argv = ["-c", str(node), sid, pin, "0", shared["frame"], str(shared["depth"]),
                    shared["context"], shared["program"], shared["launcher"]]
            with patch.object(sys, "argv", argv), patch.object(lab_scope.time, "time", return_value=2), \
                    patch.object(lab_scope, "authority", return_value=seats[0]["domain"]), \
                    patch.object(lab_scope, "spki", return_value=seats[0]["tls_spki"]), \
                    patch.object(lab_scope, "protected", side_effect=lambda path, _: data[path.name]), \
                    patch("builtins.print") as output:
                lab_scope.run()
                output.assert_called_once_with(seats[0]["approval_file"])
                for field in ("parent.bin", "uca32-parent-rules.bin", "statement.bin", sid + ".binding",
                              sid + ".mirror", sid + ".approval", "P3.pem"):
                    saved = data[field]
                    data[field] = saved + b"mismatch"
                    self.assertRaises(ValueError, lab_scope.run)
                    data[field] = saved

    def test_embedded_parser(self):
        root = Path(__file__).parent
        source = "\n".join(["__name__='_lab_embedded'",
            (root / "preflight_isolated_peers.py").read_text(), "check_peers=check",
            (root / "preflight_rep4_inventory.py").read_text(),
            (root / "lab_scope.py").read_text().rsplit('if __name__ == "_lab_embedded":', 1)[0]])
        env = {}
        exec(compile(source, "<embedded>", "exec"), env)
        for suite in env["SUITES"]:
            args = inventory(suite)
            pin = json.loads(args[0])["common"]["program"]
            env["review"](*args, compiled_program=pin)
            self.assertRaises(ValueError, env["review"], *args, compiled_program=h("mismatch"))


def reject_only(exe):
    # No valid inventory, receipt keys, TLS material, executable runtime or packets exist.
    with TemporaryDirectory(prefix="nov-unsigned-review-", dir="/tmp") as tmp:
        node = Path(tmp) / "rep4-party-0"
        session = h("offline-session")
        for p in [node, node / "sessions", node / "sessions" / session]:
            p.mkdir(mode=0o700)
        before = set(node.rglob("*"))
        for mode in ["qualify", "verify", "review-local", "inspect-local", "inspect-lab", "review-lab"]:
            result = subprocess.run([exe, mode, node, session, h("no-approval")],
                                    timeout=10, capture_output=True, text=True)
            reason = "independent lab approval" if mode.endswith("-lab") else "lab-only"
            if result.returncode != 1 or reason not in result.stderr or result.stdout:
                raise RuntimeError("unexpected CLI behavior")
        if before != set(node.rglob("*")):
            raise RuntimeError("unexpected files")
    print("6 refusals, no session writes, no MPC processes")


if __name__ == "__main__":
    if len(sys.argv) == 2 and not sys.argv[1].startswith("-"):
        reject_only(Path(sys.argv[1]).resolve())
    else:
        unittest.main()
