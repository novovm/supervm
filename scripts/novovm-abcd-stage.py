"""One-shot NUAP ladder stage. Preserve attempt even after failure. No transaction retry."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import time


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def checked(path, pin):
    data = path.read_bytes()
    require(hashlib.sha256(data).hexdigest() == pin, path)
    return data


def save(path, data):
    with path.open('xb') as f:
        f.write(data)
        f.flush()
        os.fsync(f.fileno())


# Mirrors service.rs native_asset_plan_budget().transactions. Upper bound only.
NATIVE_ASSET_MAX_ROWS = 1024


def check_isolated_v4(a, trust):
    # novovmctl flattens verification metadata into data. The pinned --reader-id
    # binary independently checks the compiled network and each supplied command.
    require((a.online_order or a.reconcile) and not getattr(a, 'handoff', False)
            and getattr(a, 'isolated_v4_h0', None) and getattr(a, 'isolated_v4_h0_pin', None),
            'isolated V4 requires --online-order and a pinned H0 report')
    chain = trust['client']['chain_id']
    require(type(chain) is int and 0 < chain < 2**64 and chain not in (4342385803560443, 7875411804)
            and trust['parent']['height'] >= 2, 'wrong isolated V4 chain or parent')
    report = json.loads(checked(a.isolated_v4_h0, a.isolated_v4_h0_pin))
    data = report['data']
    require(report['ok'] is True and report['command'] == 'native-genesis'
            and data['action'] == 'verify-approvals'
            and data['identity_and_asset_approvals_verified'] is True
            and data['expected_domain_verified'] is True, 'unverified V4 H0')
    g, init = trust['genesis'], trust['initialization']
    require(data['review_only_startup_fragment'] == dict(genesis=g, uca_initialization=init)
            and g['chain_id'] == chain and init['version'] == 4 and len(g['allocations']) == 2
            and init.get('issuance'), 'isolated V4 startup mismatch')
    build = data.get('isolated_v4_build', {})
    fields = ('GENESIS', 'INITIAL_ROOT', 'FINAL_COMMITMENT', 'VALIDATOR_SET',
              'TRANSPORT_BINDINGS', 'ECONOMY')
    prefix = 'NOVOVM_ISOLATED_V4_'
    require(isinstance(build, dict) and set(build) == {prefix + f for f in ('CHAIN', *fields)}
            and build[prefix + 'CHAIN'] == str(chain)
            and all(isinstance(v, str) and re.fullmatch('[0-9a-f]{64}', v) and v != '0'*64
                    for v in (build[prefix + f] for f in fields)), 'invalid isolated V4 build pins')
    require(g['genesis_config_commitment'] == init['expected_signing_domain'], 'wrong V4 genesis')
    for key, name in (('GENESIS', 'signing_domain'), ('INITIAL_ROOT', 'initial_root'),
                      ('FINAL_COMMITMENT', 'final_commitment')):
        require(build[prefix + key] == data['observed_' + name] == bytes(init['expected_' + name]).hex(),
                'isolated V4 commitment mismatch')


def check_body_read(a, trust, row_count, manifest=None):
    require(a.body_config and a.body_config_pin, 'pinned verifier node config required')
    cfg = json.loads(checked(a.body_config, a.body_config_pin))
    grant = cfg.get('qualification_body_read')
    require(isinstance(grant, dict), 'missing qualification body read')
    client, genesis = trust['client'], trust['genesis']
    require(cfg['genesis'] == genesis and cfg['uca_initialization'] == trust['initialization']
            and grant['chain_id'] == client['chain_id'] == genesis['chain_id']
            and grant['genesis'] == client['genesis'] == genesis['genesis_config_commitment']
            and client['protocol'] == genesis['protocol_commitment']
            and client['validator_epoch'] == genesis['validator_epoch']
            and client['validators'] == genesis['validators'], 'body read domain mismatch')
    others = [p['public_key'] for p in cfg['peers']]
    require([v['public_key'] for v in genesis['validators'] if v['public_key'] not in others]
            == [client['node']['public_key']], 'wrong verifier node')
    first, last = grant['first_height'], grant['last_height']
    parent = trust['parent']['height']
    require(0 < first <= parent + 1 <= last, 'body read height')
    require(row_count <= (last - parent) * NATIVE_ASSET_MAX_ROWS, 'body read height capacity')
    require(not cfg.get('public_finalized_bodies') and not any(
        first <= int(h) <= last for h in cfg.get('scoped_finalized_body_reads', {})),
        'overlapping body read')
    def valid_window():
        now = time.time_ns() // 1_000_000
        require(0 < grant['valid_from_ms'] <= now and
                now + a.observe_seconds * 1000 < grant['expires_ms'], 'body read time window')
    valid_window()
    require(re.fullmatch(r'novovm-mldsa65:[0-9a-f]{64}', grant['reader']), 'invalid reader')
    # Make sure the pinned binary supports live verification before first send.
    reader = [a.exe, '--reader-id', '--follow-ms', '45000', a.trust, a.trust_pin]
    if manifest is not None:
        reader.append('-')
    result = subprocess.run(reader, input=manifest, capture_output=True, timeout=a.observe_seconds)
    require(result.returncode == 0 and result.stdout.strip() == grant['reader'].encode(),
            'body reader mismatch or identity unavailable')
    valid_window()


def run(a):
    alternate = a.verifier is not None or a.verifier_pin is not None
    if alternate:
        require(a.reconcile and a.verifier and a.verifier_pin,
                'separate verifier and pin require --reconcile')
    base = a.index.parent
    checked(a.exe, a.exe_pin)
    trust = json.loads(checked(a.trust, a.trust_pin))
    client = json.loads(checked(a.client, a.client_pin))
    for field in ('chain_id', 'protocol', 'genesis', 'validator_epoch', 'validators'):
        require(client[field] == trust['client'][field], field)
    isolated = (getattr(a, 'isolated_v4_h0', None) is not None
                or getattr(a, 'isolated_v4_h0_pin', None) is not None)
    if isolated:
        check_isolated_v4(a, trust)
    else:
        require(client['chain_id'] == 7875411804 and not trust['genesis']['allocations']
                and client['chain_id'] == trust['genesis']['chain_id'], 'wrong chain')
    require(a.observe_seconds >= 45, 'observation cannot shorten the gate')
    rows = [json.loads(line) for line in checked(a.index, a.index_pin).splitlines()]
    require(rows and len({bytes(r['command']) for r in rows}) == len(rows), 'duplicate')
    paths = []
    for i, row in enumerate(rows):
        require(row['file'] == f'{i}.nuap', 'order')
        path = base / row['file']
        raw = checked(path, row['sha256'])
        n = int.from_bytes(raw[6:8], 'big')
        require(raw[:6] == b'NUAP\x01\x41' and 0 < n <= 512 and len(raw) == 8+n+1952+3309
                and hashlib.sha256(b'novovm/uca/application-command/v1\0' + raw[:6] +
                                   raw[8:8+n]).digest() == bytes(row['command']), 'command mismatch')
        require(not path.with_suffix('.attempt').exists(), 'previous attempt')
        paths.append(str(path))
    manifest = ('\n'.join(paths)+'\n').encode()
    attempt = base/'stage.attempt'
    pins = dict(chain_id=client['chain_id'], parent=trust['parent'], index=a.index_pin,
                trust=a.trust_pin, client=a.client_pin, exe=a.exe_pin)
    if isolated:
        pins['isolated_v4_h0'] = a.isolated_v4_h0_pin
    if a.reconcile:
        require(attempt.read_bytes() == a.index_pin.encode(), 'attempt mismatch')
        if alternate or isolated or (base/'outbox.json').exists():
            require(json.loads((base/'outbox.json').read_bytes()) == pins, 'outbox mismatch')
        verifier = a.exe
        name = base/f'reconcile-{time.time_ns()}'
        if alternate:
            verifier = a.verifier.resolve(strict=True)
            checked(verifier, a.verifier_pin)
            save(name.with_suffix('.pins.json'), json.dumps(
                dict(original=pins, verifier=a.verifier_pin, mode='--unordered')).encode())
        # Read-only. A successful later proof cannot rescue a failed deadline.
        result = subprocess.run([verifier, '--unordered', a.trust, a.trust_pin, '-'],
                                input=manifest, capture_output=True, timeout=a.observe_seconds)
        save(name.with_suffix('.json'), result.stdout)
        if result.returncode:
            save(name.with_suffix('.err'), result.stderr)
            raise ValueError('unknown subset, do not resubmit')
        proof = json.loads(result.stdout)
        require(proof['independently_verified_finality'] is True and proof['order_from_body'] is True
                and proof['chain_id'] == client['chain_id'] and proof['rows'] == len(rows)
                and proof['point']['height'] == trust['parent']['height'] + proof['blocks'],
                'partial reconciliation')
        print('verified after attempt, no timed score', proof['rows'])
        return
    require(not attempt.exists(), 'previous attempt, use --reconcile')
    for path in paths + [a.index]:
        with open(path, 'r+b') as f:
            os.fsync(f.fileno())
    if a.online_order:
        check_body_read(a, trust, len(rows), manifest if isolated else None)
    require(json.loads(a.progress.read_bytes())['head'] == trust['parent'], 'unexpected parent')
    save(base/'outbox.json', json.dumps(pins).encode())
    save(attempt, a.index_pin.encode())
    if os.name == 'posix':
        fd = os.open(base, os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    start = time.monotonic_ns()
    # Observers on this host use the same origin, including the cost of this write.
    save(base/'clock-origin.ns', str(start).encode())
    # Persist phase boundaries even when a later query or delivery fails.
    def mark(phase):
        save(base/(phase+'.ns'), str(time.monotonic_ns()-start).encode())

    def call(mode, config, pin):
        remaining = a.observe_seconds - (time.monotonic_ns()-start)/1e9
        require(remaining > 0, 'stage deadline')
        args = [a.exe, '--'+mode]
        if mode == 'unordered':
            # Only the timed run uses live readiness. --reconcile above keeps
            # its original read-only invocation and does not grant a score.
            remaining = min(a.observe_seconds, 45) - (time.monotonic_ns()-start)/1e9
            require(int(remaining * 1000) > 0, 'stage deadline')
            args.extend(['--follow-ms', str(int(remaining * 1000))])
        try:
            proc = subprocess.run([*args, config, pin, '-'], input=manifest,
                                  capture_output=True, timeout=remaining)
        finally:
            mark(mode)
        save(base/(mode+'.json'), proc.stdout)
        if mode == "submit" and proc.stderr:
            save(base/"delivery.log", proc.stderr)
        if proc.returncode:
            save(base/(mode+'.err'), proc.stderr)
            if mode == 'submit':
                return {}
            raise ValueError(proc.stderr[:300])
        return json.loads(proc.stdout)

    if 'NOVOVM_ABCD_ORDER_HINT' in os.environ:
        os.environ['NOVOVM_ABCD_FIRST_HEIGHT'] = str(trust['parent']['height'] + 1)
    delivery = call('submit', a.client, a.client_pin)
    delivered = time.monotonic_ns()
    confirmed = delivery.get('kind') == 'transport_delivery_only' and delivery.get('rows') == len(rows)
    if getattr(a, "handoff", False):
        # Offline peers deliberately prevent quorum. Do not infer acceptance
        # from delivery. The driver must check the synced journal separately.
        print(json.dumps(dict(transport_confirmed=confirmed, finality="unknown",
                              submitted_rows=len(rows), timed_score=False)))
        require(confirmed, 'unknown delivery, keep original attempt')
        return
    last = None

    def observe(future=None):
        # The pool may drain between blocks. Only compare the final verified
        # point; intermediate empty observations cannot truncate the series.
        nonlocal last
        budget = min(a.observe_seconds, 45) if future else a.observe_seconds
        while time.monotonic_ns()-start < budget*1_000_000_000:
            try:
                progress = json.loads(a.progress.read_bytes())
            except (PermissionError, FileNotFoundError, json.JSONDecodeError):
                progress = {}
            head = progress.get('head') or {}
            if head.get('height', 0) > trust['parent']['height'] and progress.get('pending') == 0:
                if not last or last[0] != head:
                    last = head, time.monotonic_ns()
            if future and future.done():
                proof, _, _ = future.result()
                if last and last[0]['height'] >= proof['point']['height']:
                    return
            elif last and not future:
                return
            time.sleep(.01)
        if future:
            future.result()  # Preserve a verifier timeout or rejection.
        raise TimeoutError('head observation')

    def verify_online():
        begin = time.monotonic_ns()
        proof = call('unordered', a.trust, a.trust_pin)
        return proof, begin, time.monotonic_ns()

    try:
        if a.online_order:
            with ThreadPoolExecutor() as worker:
                verification = worker.submit(verify_online)
                observe(verification)
                proof, verify_start, verify_end = verification.result()
            require(proof.get('follow') is True and proof.get('order_from_body') is True,
                    'uncertified live order')
        else:
            observe()
    finally:
        if last:
            save(base/'head.ns', str(last[1]-start).encode())
    head, observed = last
    if not a.online_order:
        verify_start = time.monotonic_ns()
        proof = call('series', a.trust, a.trust_pin)
        verify_end = time.monotonic_ns()
    end = time.monotonic_ns()
    require(proof['independently_verified_finality'] is True and proof['rows'] == len(rows)
            and proof['chain_id'] == client['chain_id'] and proof['point'] == head
            and proof['blocks'] == head['height'] - trust['parent']['height'], 'incomplete stage')
    # Four-node synchronization is scored separately against clock-origin.ns.
    report = dict(scope='client_independent_finality', transport_confirmed=confirmed,
                  passed=confirmed and end-start < 45_000_000_000,
                  rows=len(rows), blocks=proof['blocks'], height=head['height'],
                  delivery_ms=(delivered-start)/1e6, observation_ms=(observed-delivered)/1e6,
                  verification_start_ms=(verify_start-start)/1e6,
                  verification_ms=(verify_end-verify_start)/1e6,
                  verification_overlap_ms=max(0, min(verify_end, observed)-verify_start)/1e6,
                  total_ms=(end-start)/1e6,
                  observed_verified_tps=len(rows)*1e9/(end-start))
    save(base/'timing.json', json.dumps(report).encode())
    print(report)
    require(report['passed'], 'late or unknown delivery, no qualifying score')


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('exe', 'trust', 'client', 'index'):
        p.add_argument(name, type=Path)
        p.add_argument(name+'_pin')
    p.add_argument('--observe-seconds', type=int, default=45, help='drain budget, pass gate always <45s')
    mode = p.add_mutually_exclusive_group()
    mode.add_argument('--handoff', action='store_true',
                      help='exit after one delivery for restart testing, no TPS or finality claim')
    mode.add_argument('--reconcile', action='store_true', help='only verify the saved attempt, never submit')
    p.add_argument('--verifier', type=Path, help='read-only replacement for --reconcile only')
    p.add_argument('--verifier-pin', help='independently approved SHA256 of the read-only verifier')
    p.add_argument('--online-order', action='store_true', help='requires authorized finalized body reads')
    p.add_argument('--isolated-v4-h0', type=Path, help='isolated V4 native-genesis verify-approvals report')
    p.add_argument('--isolated-v4-h0-pin', help='independently approved SHA256 of that report')
    p.add_argument('--body-config', type=Path, help='verifier node config used at startup')
    p.add_argument('--body-config-pin', help='approved SHA256 of that exact node config')
    p.add_argument('progress', type=Path)
    run(p.parse_args())
