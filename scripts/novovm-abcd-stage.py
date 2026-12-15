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
    rows = [json.loads(line) for line in checked(a.index, a.index_pin).splitlines()]
    require(rows and len({bytes(r['command']) for r in rows}) == len(rows), 'duplicate')
    paths = []
    for i, row in enumerate(rows):
        require(row['file'] == f'{i}.nuap', 'order')
        path = base / row['file']
        checked(path, row['sha256'])
        require(not path.with_suffix('.attempt').exists(), 'previous attempt')
        paths.append(str(path))
    manifest = ('\n'.join(paths)+'\n').encode()
    require(json.loads(a.progress.read_bytes())['head'] == trust['parent'], 'unexpected parent')
    save(base/'stage.attempt', a.index_pin.encode())
    start = time.monotonic_ns()
    # Persist phase boundaries even when a later query or delivery fails.
    def mark(phase):
        save(base/(phase+'.ns'), str(time.monotonic_ns()-start).encode())

    def call(mode, config, pin):
        remaining = 45 - (time.monotonic_ns()-start)/1e9
        require(remaining > 0, 'stage deadline')
        try:
            proc = subprocess.run([a.exe, '--'+mode, config, pin, '-'], input=manifest,
                                  capture_output=True, timeout=remaining)
        finally:
            mark(mode)
        save(base/(mode+'.json'), proc.stdout)
        if proc.returncode:
            save(base/(mode+'.err'), proc.stderr)
            raise ValueError(proc.stderr[:300])
        return json.loads(proc.stdout)

    delivery = call('submit', a.client, a.client_pin)
    delivered = time.monotonic_ns()
    require(delivery['kind'] == 'transport_delivery_only' and delivery['rows'] == len(rows),
            'unknown delivery')
    while time.monotonic_ns()-start < 45_000_000_000:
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
            and proof['blocks'] == j['head']['height'] - trust['parent']['height']
            and end-start < 45_000_000_000, 'incomplete stage')
    report = dict(rows=len(rows), blocks=proof['blocks'], height=j['head']['height'],
                  delivery_ms=(delivered-start)/1e6, observation_ms=(observed-delivered)/1e6,
                  verification_ms=(end-observed)/1e6, total_ms=(end-start)/1e6,
                  observed_verified_tps=len(rows)*1e9/(end-start))
    save(base/'timing.json', json.dumps(report).encode())
    print(report)


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('exe', 'trust', 'client', 'index'):
        p.add_argument(name, type=Path)
        p.add_argument(name+'_pin')
    p.add_argument('--online-order', action='store_true', help='requires authorized finalized body reads')
    p.add_argument('progress', type=Path)
    run(p.parse_args())
