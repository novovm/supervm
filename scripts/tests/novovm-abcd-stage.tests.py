"""Exercise the stage with a real local input subset. No child process or network."""
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


stage = runpy.run_path(str(Path(__file__).resolve().parents[1] / "novovm-abcd-stage.py"))["run"]


class StageFaults(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = base = Path(tmp.name)
        trust = samples / 'trust145.json'
        data = json.loads(trust.read_bytes())
        (base/'client').write_text(json.dumps(data['client']))
        (base/'progress').write_text(json.dumps(dict(head=data['parent'])))
        rows = (samples/'load4096/index.jsonl').read_bytes().splitlines()[:2]
        self.assertEqual(len(rows), 2)
        (base/'index').write_bytes(b'\n'.join(rows))
        for i in range(2):
            f = f'{i}.nuap'
            (base/f).write_bytes((samples/'load4096'/f).read_bytes())
        # The executable path deliberately points at a non-executable text file.
        self.a = SimpleNamespace(exe=base/'index', trust=trust, client=base/'client',
                                 index=base/'index', progress=base/'progress',
                                 observe_seconds=120, reconcile=False, online_order=True)
        for name in ('exe', 'client', 'index', 'trust'):
            pin = hashlib.sha256(getattr(self.a, name).read_bytes()).hexdigest()
            setattr(self.a, name+'_pin', pin)

    @patch('subprocess.run', side_effect=subprocess.TimeoutExpired('interrupted', 120))
    def test_timeout_reopen_and_tamper(self, call):
        with self.assertRaises(subprocess.TimeoutExpired):
            stage(self.a)
        self.assertEqual(call.call_args.args[0][1], '--submit')
        self.assertEqual((self.root/'stage.attempt').read_bytes(), self.a.index_pin.encode())
        with self.assertRaisesRegex(ValueError, 'previous attempt'):
            stage(self.a)
        self.assertEqual(call.call_count, 1)
        self.a.reconcile = True
        with self.assertRaises(subprocess.TimeoutExpired):
            stage(self.a)
        self.assertEqual(call.call_args.args[0][1], '--unordered')
        (self.root/'1.nuap').write_bytes(b'')
        with self.assertRaises(ValueError):
            stage(self.a)
        self.assertEqual(call.call_count, 2)
        self.assertFalse((self.root/'timing.json').exists())

    @patch('subprocess.run')
    def test_handoff_is_one_shot_even_if_unconfirmed(self, call):
        self.a.handoff = True
        call.return_value = subprocess.CompletedProcess([], 1, b'', b'interrupted')
        with self.assertRaisesRegex(ValueError, 'unknown delivery'):
            stage(self.a)
        with self.assertRaisesRegex(ValueError, 'previous attempt'):
            stage(self.a)
        self.assertEqual(call.call_count, 1)
        self.assertEqual(call.call_args.args[0][1], '--submit')
        self.assertFalse((self.root/'timing.json').exists())

    @patch('subprocess.run')
    def test_handoff_stops_at_transport(self, call):
        self.a.handoff = True
        delivery = dict(kind='transport_delivery_only', rows=2)
        call.return_value = subprocess.CompletedProcess([], 0, json.dumps(delivery).encode(), b'')
        stage(self.a)
        self.assertEqual(call.call_count, 1)
        self.assertTrue((self.root/'stage.attempt').exists())
        self.assertFalse((self.root/'timing.json').exists())

    @patch('subprocess.run')
    def test_index_does_not_override_command(self, call):
        rows = self.a.index.read_text().splitlines()
        changed = json.loads(rows[0])
        changed['command'][0] ^= 1
        self.a.index.write_text(json.dumps(changed)+'\n'+rows[1])
        self.a.exe_pin = self.a.index_pin = hashlib.sha256(self.a.index.read_bytes()).hexdigest()
        with self.assertRaisesRegex(ValueError, 'command mismatch'):
            stage(self.a)
        call.assert_not_called()


if __name__ == '__main__':
    samples = Path(sys.argv.pop(1))
    unittest.main()
