"""Reconcile a failed stage with detached archive order, then reverify online.
Never submit here. Never report a recovered run as a timed benchmark.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def checked(path, pin):
    data = path.read_bytes()
    require(hashlib.sha256(data).hexdigest() == pin, path)
    return data


def run(a):
    checked(a.exe, a.exe_pin)
    trust = json.loads(checked(a.trust, a.trust_pin))
    parent = trust['parent']['height']
    report = json.loads(checked(a.archive, a.archive_pin))
    require(report['chain_id'] == trust['genesis']['chain_id']
            and report['genesis'] == trust['client']['genesis']
            and report['protocol'] == trust['client']['protocol'], 'different archive domain')
    directory = a.index.parent
    require((directory/'stage.attempt').read_text() == a.index_pin, 'different attempt')
    rows = [json.loads(line) for line in checked(a.index, a.index_pin).splitlines()]
    inputs = {}
    for i, row in enumerate(rows):
        path = directory/f'{i}.nuap'
        require(row['file'] == path.name and row['sha256'] not in inputs, 'invalid manifest')
        checked(path, row['sha256'])
        inputs[row['sha256']] = path
    order = []
    blocks = 0
    for block in report['certified_order']:
        if block['height'] <= parent:
            continue
        blocks += 1
        require(block['height'] == parent+blocks and block['requests'], 'archive gap')
        order.extend(block['requests'])
    require(order and len(order) == len(inputs) and set(order) == set(inputs),
            'not the exact request set')
    # Order is only a hint. The independent verifier must still bind every
    # reconstructed plan and receipt batch to a QC from the pinned parent.
    proc = subprocess.run([a.exe, '--series', a.trust, a.trust_pin, '-'],
                          input=''.join(str(inputs[h])+'\n' for h in order).encode(),
                          capture_output=True, check=True)
    proof = json.loads(proc.stdout)
    require(proof['independently_verified_finality'] is True and
            proof['chain_id'] == report['chain_id'] and proof['blocks'] == blocks and
            proof['rows'] == len(order) and proof['point'] == json.loads(a.progress.read_bytes())['head'],
            'wrong final point')
    with a.output.open('xb') as f:
        f.write(proc.stdout)
    print(json.dumps(dict(blocks=blocks, rows=len(order), height=parent+blocks,
                          reordered=sum(x != y for x, y in zip(inputs, order)))))


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    for key in ('exe', 'trust', 'index', 'archive'):
        p.add_argument(key, type=Path)
        p.add_argument(key+'_pin')
    p.add_argument('progress', type=Path)
    p.add_argument('output', type=Path)
    run(p.parse_args())
