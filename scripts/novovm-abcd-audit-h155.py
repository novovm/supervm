"""Offline H155 reconciliation. No submission, no signing, no node access."""
import hashlib
import json
import os
import sys
from pathlib import Path


def require(ok, label):
    if not ok:
        raise ValueError(label)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def pinned(path, pin):
    data = path.read_bytes()
    require(digest(data) == pin, path.name)
    return data


def reconcile(root):
    load = root / 'load4096'
    pin = '790ab1c67bddb24d972c01757f0f207cd464614e9b8cc0010d938d3932f100d9'
    require((load / 'stage.attempt').read_bytes() == pin.encode(), 'attempt')
    rows = pinned(load / 'index.jsonl', pin).splitlines()
    require(len(rows) == 4096, 'count')
    inputs = {}
    commands = set()
    for i, line in enumerate(rows):
        r = json.loads(line)
        require(r['file'] == f'{i}.nuap', 'order')
        raw = pinned(load / r['file'], r['sha256'])
        size = int.from_bytes(raw[6:8], 'big')
        require(raw[:6] == b'NUAP\x01\x41' and 0 < size <= 512 and
                len(raw) == 8 + size + 1952 + 3309, r['file'])
        cmd = digest(b'novovm/uca/application-command/v1\0' + raw[:6] + raw[8:8+size])
        require(cmd == bytes(r['command']).hex() and cmd not in commands, r['file'])
        commands.add(cmd)
        inputs[r['sha256']] = dict(file=r['file'], command=cmd, sha256=r['sha256'])
    witness = json.loads(pinned(root / 'witness155.json',
        '69137076d243ca76e554a04513520bb7d892d553ec92ad1078c6eb868e84db32'))
    proof = json.loads(pinned(load / 'read-1797389760860791100.json',
        'a98097f31b5e6074f3dd15ae6966cbdbda2922de64c769536706008de6148a7e'))
    require(proof['independently_verified_finality'] is True and proof['order_from_body'] is True
            and proof['chain_id'] == witness['chain_id'] == 7875411804
            and proof['point']['height'] == 155 and proof['blocks'] == 10, 'proof')
    blocks = [b for b in witness['certified_order'] if b['height'] >= 146]
    require([b['height'] for b in blocks] == list(range(146, 156)), 'heights')
    finalized = set()
    for b, p in zip(blocks, proof['per_block'], strict=True):
        require(b['height'] == p['height'] and len(b['requests']) == p['rows'], 'block')
        for h in b['requests']:
            require(h in inputs and h not in finalized, 'unexpected or repeated request')
            finalized.add(h)
    require(len(finalized) == proof['rows'] == 2853, 'verified count')
    for path in ['A-end2.json', 'B3end.json', 'windows/C2.json', 'D-end2.json', 'windows/C1.json']:
        status = json.loads((root / path).read_bytes())
        if path == 'windows/C1.json':
            pinned(root / path, '6f75b3c3eecaf43a467b13e4d583760617d883a5fac191eebffaae15ded3797a')
            require(status['pending_bytes'] == sum((load / r['file']).stat().st_size
                    for h, r in inputs.items() if h not in finalized), 'pending bytes')
        require(status['chain_id'] == proof['chain_id'] and status['head'] == proof['point']
                and status['pending'] == (1243 if path == 'windows/C1.json' else 0), path)
    remaining = [r for h, r in inputs.items() if h not in finalized]
    return b''.join((json.dumps(r, separators=(',', ':'))+'\n').encode() for r in remaining)


if __name__ == '__main__':
    base = Path(sys.argv[1])
    data = reconcile(base)
    out = base / 'unknown155.jsonl'
    if not out.exists():
        with out.open('xb') as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
    require(out.read_bytes() == data, 'different reconciliation output')
    print(len(data.splitlines()), digest(data))
