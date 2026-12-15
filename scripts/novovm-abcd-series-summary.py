"""Summarize one completed novovm-abcd-series run. Checks evidence links, not signatures."""
import argparse
import hashlib
import json
import statistics
from pathlib import Path


def require(ok, message):
    if not ok:
        raise ValueError(message)


def summarize(directory, timings, trust_pin, index_pin):
    index = (directory / 'index.jsonl').read_bytes()
    require(hashlib.sha256(index).hexdigest() == index_pin, 'wrong index')
    rows = [json.loads(line) for line in index.splitlines()]
    times = [json.loads(line) for line in timings.read_text(encoding='utf-8-sig').splitlines()]
    require(rows and len(times) == len(rows), 'incomplete series')
    require(len({bytes(r['command']) for r in rows}) == len(rows), 'duplicate command')
    phases = {name: [] for name in ('delivery', 'wait_for_local_head', 'online_verification',
                                    'end_to_end')}
    previous = None
    for n, (row, t) in enumerate(zip(rows, times)):
        h = t['height']
        prefix = directory / f'h{h}'
        trust = prefix.with_suffix('.json').read_bytes()
        if previous is None:
            require(hashlib.sha256(trust).hexdigest() == trust_pin, 'wrong first height trust')
            expected = json.loads(trust)
        require(json.loads(trust) == expected and expected['parent']['height'] + 1 == h,
                'broken parent or changed trust')
        tx = directory / f'{n}.nuap'
        digest = hashlib.sha256(tx.read_bytes()).hexdigest()
        require(row['file'] == tx.name and row['sha256'] == digest ==
                tx.with_suffix('.attempt').read_text(), 'request mismatch')
        delivery = json.loads(prefix.with_suffix('.submit').read_bytes())
        require(delivery['result']['kind'] == 'transport_delivery_only', 'submission missing')
        proof = json.loads(prefix.with_suffix('.verified').read_bytes())
        require(proof['kind'] == 'certified_online_nuap_block' and
                proof['independently_verified_finality'] is True and
                proof['height'] == proof['point']['height'] == h and
                proof['requests'] == [digest] and
                proof['chain_id'] == expected['genesis']['chain_id'], 'wrong verified output')
        expected['parent'] = proof['point']
        a, b, c, d = (t[k+'_ns'] for k in ('submit', 'delivery', 'local_observation', 'verified'))
        require(all(type(v) is int for v in (a, b, c, d)) and 0 < a <= b <= c <= d and
                (previous is None or previous <= a) and 0 < d-a < 45_000_000_000,
                'invalid timeline or missed deadline')
        previous = d
        for samples, ns in zip(phases.values(), (b-a, c-b, d-c, d-a)):
            samples.append(ns / 1e6)
    return dict(first=times[0]['height'], last=times[-1]['height'], count=len(rows),
                wall_s=(previous-times[0]['submit_ns'])/1e9,
                milliseconds={k: dict(median=statistics.median(v), p95=sorted(v)[(95*len(v)-1)//100],
                                      maximum=max(v)) for k, v in phases.items()})


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('directory', type=Path)
    p.add_argument('timings', type=Path)
    p.add_argument('first_height_config_sha256')
    p.add_argument('index_sha256')
    args = p.parse_args()
    print(json.dumps(summarize(args.directory, args.timings, args.first_height_config_sha256,
                               args.index_sha256)))
