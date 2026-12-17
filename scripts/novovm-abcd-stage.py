"""One-shot NUAP ladder stage. Preserve attempt even after failure. No transaction retry."""
import argparse
import hashlib
import json
import os
from pathlib import Path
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


def run(a):
    base = a.index.parent
    checked(a.exe, a.exe_pin)
    trust = json.loads(checked(a.trust, a.trust_pin))
    client = json.loads(checked(a.client, a.client_pin))
    for field in ('chain_id', 'protocol', 'genesis', 'validator_epoch', 'validators'):
        require(client[field] == trust['client'][field], field)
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
    if a.reconcile:
        require(attempt.read_bytes() == a.index_pin.encode(), 'attempt mismatch')
        if (base/'outbox.json').exists():
            require(json.loads((base/'outbox.json').read_bytes()) == pins, 'outbox mismatch')
        # Read-only. A successful later proof cannot rescue a failed deadline.
        result = subprocess.run([a.exe, '--unordered', a.trust, a.trust_pin, '-'],
                                input=manifest, capture_output=True, timeout=a.observe_seconds)
        name = base/f'reconcile-{time.time_ns()}'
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
    require(json.loads(a.progress.read_bytes())['head'] == trust['parent'], 'unexpected parent')
    require(not attempt.exists(), 'previous attempt, use --reconcile')
    for path in paths + [a.index]:
        with open(path, 'r+b') as f:
            os.fsync(f.fileno())
    save(base/'outbox.json', json.dumps(pins).encode())
    save(attempt, a.index_pin.encode())
    if os.name == 'posix':
        fd = os.open(base, os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    start = time.monotonic_ns()
    # Persist phase boundaries even when a later query or delivery fails.
    def mark(phase):
        save(base/(phase+'.ns'), str(time.monotonic_ns()-start).encode())

    def call(mode, config, pin):
        remaining = a.observe_seconds - (time.monotonic_ns()-start)/1e9
        require(remaining > 0, 'stage deadline')
        try:
            proc = subprocess.run([a.exe, '--'+mode, config, pin, '-'], input=manifest,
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
    while time.monotonic_ns()-start < a.observe_seconds*1_000_000_000:
        try:
            j = json.loads(a.progress.read_bytes())
        except (PermissionError, FileNotFoundError, json.JSONDecodeError):
            j = {}
        if j.get('head', {}).get('height', 0) > trust['parent']['height'] and j['pending'] == 0:
            break
        time.sleep(.01)
    else:
        raise TimeoutError('head observation')
    observed = time.monotonic_ns()
    mark('head')
    proof = call('unordered' if a.online_order else 'series', a.trust, a.trust_pin)
    end = time.monotonic_ns()
    if a.online_order:
        require(proof.get('order_from_body') is True, 'uncertified order')
    require(proof['independently_verified_finality'] is True and proof['rows'] == len(rows)
            and proof['chain_id'] == client['chain_id'] and proof['point'] == j['head']
            and proof['blocks'] == j['head']['height'] - trust['parent']['height'], 'incomplete stage')
    report = dict(transport_confirmed=confirmed, passed=confirmed and end-start < 45_000_000_000, rows=len(rows), blocks=proof['blocks'], height=j['head']['height'],
                  delivery_ms=(delivered-start)/1e6, observation_ms=(observed-delivered)/1e6,
                  verification_ms=(end-observed)/1e6, total_ms=(end-start)/1e6,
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
    p.add_argument('--online-order', action='store_true', help='requires authorized finalized body reads')
    p.add_argument('progress', type=Path)
    run(p.parse_args())
