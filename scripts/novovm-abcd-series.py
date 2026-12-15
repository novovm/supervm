"""One signed NUAP per height. Only for the pre-approved four-seat no-asset domain."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time


def check(ok, msg):
    if not ok:
        raise ValueError(msg)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def write(path, data):
    with path.open('xb') as f:
        f.write(data)
        f.flush()
        os.fsync(f.fileno())


def capture(argv, path, deadline):
    remaining = (deadline - time.monotonic_ns()) / 1e9
    check(remaining > 0, '45s deadline')
    proc = subprocess.run(argv, capture_output=True, timeout=remaining)
    write(path, proc.stdout)
    if proc.returncode:
        write(path.with_suffix('.err'), proc.stderr)
        raise ValueError(f'{path.name} failed, inspect before continuing')
    return json.loads(proc.stdout)


def run(args):
    trust_raw = args.trust.read_bytes()
    check(digest(trust_raw) == args.trust_pin, 'wrong starting trust')
    trust = json.loads(trust_raw)
    client = json.loads(args.submit_config.read_bytes())
    g = trust['genesis']
    check(7_000_000_000 <= g['chain_id'] < 8_000_000_000 and not g['allocations']
          and len(g['validators']) == 4 and all(v['weight'] == 1 for v in g['validators'])
          and bytes(g['protocol_commitment']) == hashlib.sha256(
              b'NOVOVM/qualification/ml-dsa-65/nuap-only/v1').digest(), 'wrong qualification')
    for key in ('chain_id', 'genesis', 'protocol', 'validators', 'validator_epoch'):
        check(client[key] == trust['client'][key], 'different submission domain')
    for name in ['client', 'verifier', 'submit_config']:
        check(digest(getattr(args, name).read_bytes()) == getattr(args, name+'_pin'), name)
    index = args.index.read_bytes()
    rows = [json.loads(line) for line in index.splitlines()]
    check(digest(index) == args.index_pin and rows, 'index mismatch')
    check(len({bytes(row['command']) for row in rows}) == len(rows), 'repeated command')
    # Keep the ledger of attempts with the original signed corpus. Never retry a send.
    for n, row in enumerate(rows):
        height = trust['parent']['height'] + 1
        check(row['file'] == f'{n}.nuap', 'unexpected order')
        tx = args.index.parent / row['file']
        check(digest(tx.read_bytes()) == row['sha256'], 'request pin')
        prefix = args.index.parent / f'h{height}'
        config = prefix.with_suffix('.json')
        data = json.dumps(trust, separators=(',', ':')).encode()
        write(config, data)
        write(tx.with_suffix('.attempt'), row['sha256'].encode())
        start = time.monotonic_ns()
        deadline = start + 45_000_000_000
        submission = capture([args.client, args.submit_config, 'submit-application', tx],
                             prefix.with_suffix('.submit'), deadline)
        delivered = time.monotonic_ns()
        check(submission['result']['kind'] == 'transport_delivery_only', 'unknown delivery')
        while True:
            # Only poll a local progress observation. Never use it as a trust anchor.
            try:
                current = json.loads(args.progress.read_bytes()).get('head')
            except (FileNotFoundError, json.JSONDecodeError, PermissionError):
                current = None
            check(time.monotonic_ns() < deadline, 'local head deadline')
            if current and current['height'] >= height:
                break
            time.sleep(.01)
        observed = time.monotonic_ns()
        proof = capture([args.verifier, config, digest(data), tx],
                        prefix.with_suffix('.verified'), deadline)
        check(proof['independently_verified_finality'] is True and
              proof['height'] == height and proof['chain_id'] == g['chain_id'] and
              proof['requests'] == [row['sha256']] and proof['point'] == current,
              'mismatched certificate')
        trust['parent'] = proof['point']
        end = time.monotonic_ns()
        print(json.dumps(dict(height=height, submit_ns=start, delivery_ns=delivered,
                              local_observation_ns=observed, verified_ns=end,
                              elapsed_ms=(end-start)/1e6)), flush=True)
        check(end < deadline, '45s deadline exceeded')


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    for field in ['trust', 'client', 'verifier', 'submit_config', 'index']:
        p.add_argument(field, type=Path)
        p.add_argument(field+'_pin')
    p.add_argument('progress', type=Path)
    run(p.parse_args())
