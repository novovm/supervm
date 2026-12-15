"""Run with python -B scripts/tests/novovm-abcd-preflight.tests.py."""
import hashlib
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

api = runpy.run_path(str(Path(__file__).resolve().parents[1] / "novovm-abcd-preflight.py"))
plan, verify = api["plan"], api["verify_host"]


def write(path, value):
    raw = json.dumps(value).encode()
    path.write_bytes(raw)
    return hashlib.sha256(raw).hexdigest()


class Preflight(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.runtime = dict(source="abc", profile="release", files=[])
        manifest = dict(self.runtime, files=[], features=[])
        for os, suffix, lib in (("windows", ".exe", "aoem_ffi.dll"), ("linux", "", "libaoem_ffi.so")):
            base = self.root / os
            base.mkdir()
            for stem in ("novovm-node", "novovm-native-client"):
                name = stem + suffix
                digest = write(base / name, name)
                manifest["files"].append(dict(Path=os + "/" + name, Hash=digest))
            for component, name in (("aoem", lib), ("verifier", "proof-check" + suffix)):
                digest = write(base / name, name)
                self.runtime["files"].append(dict(platform=os, component=component, name=name, sha256=digest))
        write(self.root / "manifest.json", manifest)
        self.pin = write(self.root / "runtime.json", self.runtime)
        for i, role in enumerate("ABCD"):
            run = "a" * 32
            base = "novovm-qualification/" + run + "/" + role + "/"
            write(self.root / (role + ".intent.json"), dict(
                run_id=run, chain_id=7000000000, host=role, weight=1, source="abc",
                relative_store=base + "db", relative_identity=base + "custody",
                test_port=45000+i, rounds=[77, 88, 444], gate_ms=45000, ready=False))

    def host(self, data, os, role, pin):
        base = self.root / os
        (base / "runtime.json").write_bytes((self.root / "runtime.json").read_bytes())
        expected = write(base / "preflight.json", data)
        with patch("platform.system", return_value=os), patch("platform.machine", return_value="AMD64"):
            return verify(base, role, expected, pin)

    def test_old(self):
        data = plan(self.root, "abc")
        self.assertFalse(data["ready"])
        for field in ("runtime_sha256", "runtime_pins", "ready"):
            del data[field]
        result = self.host(data, "windows", "A", None)
        self.assertEqual(result["stage"], "host-binaries-only")
        self.assertFalse(result["ready"] or result["qualified"])

    def test_full(self):
        data = plan(self.root, "abc", self.pin)
        self.assertEqual(len(data["runtime_pins"]), 4)
        for os, role in (("linux", "B"), ("windows", "A")):
            result = self.host(data, os, role, self.pin)
            self.assertEqual(len(result["runtime_pins"]), 2)
            self.assertFalse(result["ready"] or result["qualified"])
            with self.assertRaises(ValueError):
                self.host(data, os, role, None)

    def test_tamper(self):
        data = plan(self.root, "abc", self.pin)
        write(self.root / "linux/proof-check", "changed")
        with self.assertRaises(ValueError):
            self.host(data, "linux", "B", self.pin)
        with self.assertRaises(ValueError):
            plan(self.root, "abc", self.pin)
        with self.assertRaises(ValueError):
            plan(self.root, "abc", "0"*64)

    def test_invalid(self):
        for change in ({"name": "../proof"}, {"name": "aoem_ffi.dll"}, {"component": "aoem"}):
            data = json.loads(json.dumps(self.runtime))
            data["files"][1].update(change)
            with self.assertRaises(ValueError):
                plan(self.root, "abc", write(self.root / "runtime.json", data))
        self.runtime["files"].pop()
        with self.assertRaises(ValueError):
            plan(self.root, "abc", write(self.root / "runtime.json", self.runtime))


if __name__ == "__main__":
    unittest.main()
