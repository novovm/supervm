"""Exercise the stage with a real local input subset. No child process or network."""
import hashlib
import itertools
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import patch


stage = runpy.run_path(str(Path(__file__).resolve().parents[1] / "novovm-abcd-stage.py"))["run"]


class StageFaults(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = base = Path(tmp.name)
        stage_dir = samples.name.startswith('H') and samples.name[1:].isdigit()
        trust = (samples.parent / f'trust-{samples.name[1:]}.json' if stage_dir
                 else samples / 'trust145.json')
        load = samples if stage_dir else samples/'load4096'
        data = json.loads(trust.read_bytes())
        (base/'client').write_text(json.dumps(data['client']))
        (base/'progress').write_text(json.dumps(dict(head=data['parent'])))
        rows = (load/'index.jsonl').read_bytes().splitlines()[:2]
        self.assertEqual(len(rows), 2)
        (base/'index').write_bytes(b'\n'.join(rows))
        for i in range(2):
            f = f'{i}.nuap'
            (base/f).write_bytes((load/f).read_bytes())
        # The executable path deliberately points at a non-executable text file.
        self.a = SimpleNamespace(exe=base/'index', trust=trust, client=base/'client',
                                 index=base/'index', progress=base/'progress',
                                 observe_seconds=120, reconcile=False, online_order=False,
                                 verifier=None, verifier_pin=None,
                                 isolated_v4_h0=None, isolated_v4_h0_pin=None,
                                 body_config=None, body_config_pin=None)
        for name in ('exe', 'client', 'index', 'trust'):
            pin = hashlib.sha256(getattr(self.a, name).read_bytes()).hexdigest()
            setattr(self.a, name+'_pin', pin)

    @patch('subprocess.run')
    def test_isolated_v4_pins_before_attempt(self, call):
        # Exercise only the Python boundary. The archived inputs stay unchanged.
        a = self.a
        trust = json.loads(a.trust.read_bytes())
        g, init = trust['genesis'], trust['initialization']
        a.trust = self.root/'trust'
        a.isolated_v4_h0 = self.root/'h0'
        a.online_order = True
        prefix = 'NOVOVM_ISOLATED_V4_'
        build = {prefix + k: hashlib.sha256(k.encode()).hexdigest()
                 for k in ('VALIDATOR_SET', 'TRANSPORT_BINDINGS', 'ECONOMY')}
        data = dict(action='verify-approvals', expected_domain_verified=True,
                    identity_and_asset_approvals_verified=True, isolated_v4_build=build,
                    review_only_startup_fragment=dict(genesis=g, uca_initialization=init))
        for k, name in [('GENESIS', 'signing_domain'), ('INITIAL_ROOT', 'initial_root'),
                        ('FINAL_COMMITMENT', 'final_commitment')]:
            build[prefix + k] = data['observed_'+name] = bytes(init['expected_'+name]).hex()
        report = dict(ok=True, command='native-genesis', data=data)

        def pin(name, value):
            raw = json.dumps(value).encode()
            getattr(a, name).write_bytes(raw)
            setattr(a, name+'_pin', hashlib.sha256(raw).hexdigest())

        def rejected(reason):
            with self.assertRaisesRegex(ValueError, reason):
                stage(a)
            self.assertFalse((self.root/'outbox.json').exists() or (self.root/'stage.attempt').exists())

        init.update(version=4, issuance={'proof': []})
        g['allocations'] = [{}, {}]
        for chain in (4342385803560443, 7875411804, 7875411805):
            trust['client']['chain_id'] = g['chain_id'] = chain
            build[prefix + 'CHAIN'] = str(chain)
            pin('trust', trust)
            pin('client', trust['client'])
            pin('isolated_v4_h0', report)
            if chain != 7875411805:
                rejected('wrong isolated V4 chain')
        a.online_order = False
        rejected('requires --online-order')
        a.online_order = True
        a.isolated_v4_h0_pin = None
        rejected('pinned H0')
        a.isolated_v4_h0_pin = '0'*64
        rejected('h0')
        for key, value, reason in [('CHAIN', str(chain+1), 'build pins'),
                                   ('ECONOMY', 'A'*64, 'build pins'),
                                   ('INITIAL_ROOT', 'a'*64, 'commitment mismatch')]:
            old, build[prefix + key] = build[prefix + key], value
            pin('isolated_v4_h0', report)
            rejected(reason)
            build[prefix + key] = old
        data['expected_domain_verified'] = False
        pin('isolated_v4_h0', report)
        rejected('unverified V4 H0')
        data['expected_domain_verified'] = True
        approvals, init['approvals'] = init['approvals'], []
        pin('isolated_v4_h0', report)
        rejected('startup mismatch')
        init['approvals'] = approvals
        pin('isolated_v4_h0', report)
        call.assert_not_called()

        cfg_path = samples.parent/'windows/C.json'
        if not cfg_path.exists():
            return
        cfg = json.loads(cfg_path.read_bytes())
        rejected('pinned verifier')
        a.body_config = self.root/'config'
        cfg.update(genesis=g, uca_initialization=init)
        grant = cfg['qualification_body_read']
        grant['chain_id'] = chain
        pin('body_config', cfg)
        with patch('time.time_ns', return_value=grant['valid_from_ms']*1000000):
            call.return_value = subprocess.CompletedProcess([], 1, b'', b'wrong input domain')
            rejected('reader mismatch')
            self.assertEqual(call.call_args.args[0],
                             [a.exe, '--reader-id', '--follow-ms', '45000', a.trust, a.trust_pin, '-'])
            call.side_effect = [subprocess.CompletedProcess([], 0, grant['reader'].encode(), b''),
                                subprocess.TimeoutExpired('interrupted', 120)]
            with self.assertRaises(subprocess.TimeoutExpired):
                stage(a)
            self.assertEqual([x.args[0][1] for x in call.call_args_list],
                             ['--reader-id', '--reader-id', '--submit'])
            self.assertEqual(call.call_args_list[-2].kwargs['input'], call.call_args.kwargs['input'])
        self.assertEqual(json.loads((self.root/'outbox.json').read_bytes())['isolated_v4_h0'],
                         a.isolated_v4_h0_pin)
        a.reconcile = True
        report['timestamp_unix_ms'] = 1
        pin('isolated_v4_h0', report)
        with self.assertRaisesRegex(ValueError, 'outbox mismatch'):
            stage(a)
        self.assertEqual(call.call_count, 3)

    @patch('subprocess.run')
    def test_reconcile_separate_verifier(self, call):
        a = self.a
        a.verifier, a.verifier_pin = a.client, a.client_pin
        with self.assertRaisesRegex(ValueError, 'require --reconcile'):
            stage(a)
        marker, box = self.root/'stage.attempt', self.root/'outbox.json'
        self.assertFalse(marker.exists() or box.exists())
        a.reconcile = True
        marker.write_bytes(a.index_pin.encode())
        with self.assertRaises(FileNotFoundError):
            stage(a)
        pins = dict(chain_id=7875411804, parent=json.loads(a.trust.read_bytes())['parent'],
                    index=a.index_pin, trust=a.trust_pin, client=a.client_pin, exe=a.exe_pin)
        box.write_bytes(json.dumps(dict(pins, exe=a.verifier_pin)).encode())
        with self.assertRaisesRegex(ValueError, 'outbox mismatch'):
            stage(a)
        box.write_bytes(json.dumps(pins).encode())
        before = (box.read_bytes(), marker.read_bytes())
        for bad in (None, a.exe_pin):
            a.verifier_pin = bad
            with self.assertRaises(ValueError):
                stage(a)
        call.assert_not_called()
        a.verifier_pin = a.client_pin
        call.side_effect = subprocess.TimeoutExpired('read only', 120)
        with self.assertRaises(subprocess.TimeoutExpired):
            stage(a)
        call.assert_called_once()
        self.assertEqual(call.call_args.args[0],
                         [a.verifier.resolve(), '--unordered', a.trust, a.trust_pin, '-'])
        self.assertEqual(before, (box.read_bytes(), marker.read_bytes()))
        self.assertFalse((self.root/'timing.json').exists())
        audit = json.loads(next(self.root.glob('reconcile-*.pins.json')).read_bytes())
        self.assertEqual((audit['original'], audit['verifier']), (pins, a.client_pin))

    @patch('subprocess.run')
    def test_online_preflight_before_attempt(self, call):
        a = self.a
        a.online_order = True
        def rejected(reason):
            with self.assertRaisesRegex(ValueError, reason):
                stage(a)
            for name in ('outbox.json', 'stage.attempt'):
                self.assertFalse((self.root/name).exists())
        rejected('pinned verifier')
        cfg_path = samples.parent/'windows/C.json'
        if not cfg_path.exists():
            return
        a.body_config = cfg_path
        a.body_config_pin = hashlib.sha256(cfg_path.read_bytes()).hexdigest()
        grant = json.loads(cfg_path.read_bytes())['qualification_body_read']
        a.body_config = self.root/'config'
        for field, value, reason in (
            ('chain_id', grant['chain_id'] + 1, 'domain mismatch'),
            ('genesis', [0] * 32, 'domain mismatch'),
            ('first_height', grant['last_height'] + 1, 'body read height'),
        ):
            cfg = json.loads(cfg_path.read_bytes())
            cfg['qualification_body_read'][field] = value
            a.body_config.write_bytes(json.dumps(cfg).encode())
            a.body_config_pin = hashlib.sha256(a.body_config.read_bytes()).hexdigest()
            rejected(reason)
        a.body_config = cfg_path
        a.body_config_pin = hashlib.sha256(cfg_path.read_bytes()).hexdigest()
        with patch('time.time_ns', return_value=(grant['expires_ms']-120000)*1000000):
            rejected('time window')
        call.assert_not_called()
        with patch('time.time_ns', return_value=grant['valid_from_ms']*1000000):
            call.return_value = subprocess.CompletedProcess([], 0, b'wrong reader', b'')
            rejected('reader mismatch')
            self.assertEqual(call.call_args.args[0],
                             [a.exe, '--reader-id', '--follow-ms', '45000', a.trust, a.trust_pin])
            call.side_effect = [subprocess.CompletedProcess([], 0, grant['reader'].encode(), b''),
                                subprocess.TimeoutExpired('interrupted', 120)]
            with self.assertRaises(subprocess.TimeoutExpired):
                stage(a)
            self.assertEqual(call.call_args.args[0][1], '--submit')
        self.assertTrue((self.root/'stage.attempt').exists())
        a.reconcile = True
        a.body_config = None
        call.side_effect = subprocess.TimeoutExpired('read only', 120)
        with self.assertRaises(subprocess.TimeoutExpired):
            stage(a)
        self.assertEqual(call.call_args.args[0][1], '--unordered')

    @patch('subprocess.run')
    def test_online_height_capacity(self, call):
        a = self.a
        cfg_path = samples.parent/'windows/C.json'
        if not cfg_path.exists():
            self.skipTest('requires archived C body grant')
        cfg = json.loads(cfg_path.read_bytes())
        grant = cfg['qualification_body_read']
        parent = json.loads(a.trust.read_bytes())['parent']['height']
        a.online_order = True
        a.body_config = self.root/'config'
        rows = (samples/'index.jsonl').read_bytes().splitlines()[:1025]
        self.assertEqual(len(rows), 1025)
        for i in range(2, len(rows)):
            name = f'{i}.nuap'
            (self.root/name).write_bytes((samples/name).read_bytes())
        call.return_value = subprocess.CompletedProcess([], 0, b'wrong reader', b'')
        for count, heights, fits in ((1025, 1, False), (1024, 1, True), (1025, 2, True)):
            grant['last_height'] = parent + heights
            a.body_config.write_bytes(json.dumps(cfg).encode())
            a.body_config_pin = hashlib.sha256(a.body_config.read_bytes()).hexdigest()
            a.index.write_bytes(b'\n'.join(rows[:count]))
            a.index_pin = a.exe_pin = hashlib.sha256(a.index.read_bytes()).hexdigest()
            call.reset_mock()
            with patch('time.time_ns', return_value=grant['valid_from_ms']*1000000):
                with self.assertRaisesRegex(ValueError, 'reader mismatch' if fits else 'height capacity'):
                    stage(a)
            self.assertEqual([c.args[0][1] for c in call.call_args_list],
                             ['--reader-id'] if fits else [])
            for name in ('outbox.json', 'stage.attempt'):
                self.assertFalse((self.root/name).exists())

    @patch('subprocess.run')
    def test_timeout_reopen_and_tamper(self, call):
        origin = self.root/'clock-origin.ns'
        start = 179327906000000
        def interrupted(*args, **kwargs):
            self.assertEqual(int(origin.read_bytes()), start)
            clock.return_value += 123456789
            raise subprocess.TimeoutExpired('interrupted', 120)
        call.side_effect = interrupted
        with patch('time.monotonic_ns', return_value=start) as clock, self.assertRaises(subprocess.TimeoutExpired):
            stage(self.a)
        self.assertEqual(int((self.root/'submit.ns').read_bytes()), 123456789)
        call.side_effect = subprocess.TimeoutExpired('read only', 120)
        self.assertEqual(call.call_args.args[0][1], '--submit')
        self.assertEqual((self.root/'stage.attempt').read_bytes(), self.a.index_pin.encode())
        with self.assertRaisesRegex(ValueError, 'previous attempt'):
            stage(self.a)
        self.assertEqual(call.call_count, 1)
        self.a.reconcile = True
        with self.assertRaises(subprocess.TimeoutExpired):
            stage(self.a)
        self.assertEqual(call.call_args.args[0][1], '--unordered')
        self.assertEqual(int(origin.read_bytes()), start)
        (self.root/'1.nuap').write_bytes(b'')
        with self.assertRaises(ValueError):
            stage(self.a)
        self.assertEqual(call.call_count, 2)
        self.assertFalse((self.root/'timing.json').exists())

    def live_stage(self, call, verify):
        a = self.a
        a.online_order = True
        a.body_config = samples.parent/'windows/C.json'
        if not a.body_config.exists():
            self.skipTest('requires archived C body grant')
        a.body_config_pin = hashlib.sha256(a.body_config.read_bytes()).hexdigest()
        grant = json.loads(a.body_config.read_bytes())['qualification_body_read']

        def invoke(argv, **kwargs):
            if argv[1] == '--reader-id':
                return subprocess.CompletedProcess(argv, 0, grant['reader'].encode(), b'')
            if argv[1] == '--submit':
                self.assertTrue((self.root/'stage.attempt').exists())
                return subprocess.CompletedProcess(
                    argv, 0, b'{"kind":"transport_delivery_only","rows":2}', b'')
            self.assertEqual(argv[1:3], ['--unordered', '--follow-ms'])
            self.assertTrue(0 < int(argv[3]) <= kwargs['timeout'] * 1000 <= 45000)
            self.assertEqual(argv[4:], [a.trust, a.trust_pin, '-'])
            self.assertTrue((self.root/'submit.ns').exists())
            return verify(argv)

        call.side_effect = invoke
        with patch('time.time_ns', return_value=grant['valid_from_ms']*1000000):
            stage(a)

    @patch('subprocess.run')
    def test_live_verifier_does_not_wait_for_empty_pool_or_stop_at_first_drain(self, call):
        a = self.a
        parent = json.loads(a.trust.read_bytes())['parent']
        intermediate = dict(parent, height=parent['height']+1)
        final = dict(parent, height=parent['height']+2)
        chain = json.loads(a.client.read_bytes())['chain_id']
        waiting = threading.Event()
        transition = threading.Event()
        original = Path.read_bytes

        def progress(path):
            if path == a.progress and (self.root/'submit.ns').exists():
                self.assertTrue(waiting.wait(2), 'verifier did not start after delivery')
                if not transition.is_set():
                    transition.set()
                    return json.dumps(dict(head=intermediate, pending=0)).encode()
                return json.dumps(dict(head=final, pending=0)).encode()
            return original(path)

        def verify(argv):
            self.assertEqual(json.loads(original(a.progress))['head'], parent)
            waiting.set()
            self.assertTrue(transition.wait(2), 'head observation did not overlap')
            proof = dict(independently_verified_finality=True, order_from_body=True,
                         follow=True, rows=2, blocks=2, chain_id=chain, point=final)
            return subprocess.CompletedProcess(argv, 0, json.dumps(proof).encode(), b'')

        with patch.object(Path, 'read_bytes', progress), patch(
                'time.monotonic_ns', side_effect=itertools.count(0, 1_000_000)):
            self.live_stage(call, verify)
        self.assertEqual(call.call_count, 3)
        result = json.loads((self.root/'timing.json').read_bytes())
        self.assertTrue(result['passed'])
        self.assertEqual(result['height'], final['height'])
        self.assertGreater(result['verification_overlap_ms'], 0)
        self.assertLess(result['verification_start_ms'], int((self.root/'head.ns').read_bytes())/1e6)

    @patch('subprocess.run')
    def test_live_verifier_failure_never_resubmits_or_scores(self, call):
        def rejected(argv):
            return subprocess.CompletedProcess(argv, 1, b'', b'QC mismatch')
        with self.assertRaisesRegex(ValueError, 'QC mismatch'):
            self.live_stage(call, rejected)
        self.assertEqual([c.args[0][1] for c in call.call_args_list],
                         ['--reader-id', '--submit', '--unordered'])
        self.assertTrue((self.root/'stage.attempt').exists())
        self.assertFalse((self.root/'timing.json').exists())
        with self.assertRaisesRegex(ValueError, 'previous attempt'):
            stage(self.a)
        self.assertEqual(call.call_count, 3)

    @patch('subprocess.run')
    def test_live_verified_point_must_match_observed_head(self, call):
        a = self.a
        def verify(argv):
            h = json.loads(a.trust.read_bytes())['parent']['height'] + 1
            a.progress.write_text(json.dumps(dict(head=dict(height=h, state_version=2), pending=0)))
            proof = dict(independently_verified_finality=True, order_from_body=True,
                         follow=True, rows=2, blocks=1, chain_id=json.loads(a.client.read_bytes())['chain_id'],
                         point=dict(height=h, state_version=3))
            return subprocess.CompletedProcess(argv, 0, json.dumps(proof).encode(), b'')
        with self.assertRaisesRegex(ValueError, 'incomplete stage'):
            self.live_stage(call, verify)
        self.assertFalse((self.root/'timing.json').exists())
        self.assertTrue((self.root/'head.ns').exists())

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
