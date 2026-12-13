"""Compare unsigned Rep4 -v valid runs only. No identity or admission checks."""
from pathlib import Path
import json
import re
import sys
from statistics import median

NUM = r'([0-9]+(?:\.[0-9]+)?(?:e-?[0-9]+)?)'
PHASE = NUM + r' seconds \(' + NUM + r' MB, (\d+) rounds, ' + NUM + ' CPU seconds, ' + NUM + r' communication seconds\)'
FIELDS = ('seconds', 'MB', 'counter', 'cpu_s', 'communication_s')


def match(pattern, line):
    m = re.fullmatch(pattern, line.strip())
    if not m:
        raise ValueError('inconsistent or incomplete lab profile')
    return m.groups()


def compare(folder, label, epoch):
    rows = []
    for i in range(4):
        lines = (folder / f'P{i}-{label}.log').read_text(encoding='ascii').splitlines()
        ready, result, stats, total, sent, glob, end = lines
        match(f'ARITH_ONLY ready P{i} case=valid start={epoch} no_admission=true', ready)
        h, = match(r'RESULT valid ([a-f0-9]{64})', result)
        stats = match('Spent ' + PHASE + ' on the online phase and ' + PHASE +
                      r' on the preprocessing/offline phase\.', stats)
        timer = float(match('Time = ' + NUM + ' seconds', total)[0])
        mb, rounds = match('Data sent = ' + NUM + rf' MB in ~(\d+) rounds \(party {i} only\)', sent)
        all_mb = float(match('Global data sent = ' + NUM + r' MB \(all parties\)', glob)[0])
        wall = float(match(f'ARITH_ONLY P{i} case=valid bit=1 elapsed_s=' + NUM +
                           ' signatures=0 admission=false', end)[0])
        if not 0 < timer <= wall <= 120:
            raise ValueError('invalid timing')
        rows.append(dict(party=i, digest=h, online=dict(zip(FIELDS, map(float, stats[:5]))),
                         prep=dict(zip(FIELDS, map(float, stats[5:]))), timer_s=timer,
                         sent_MB=float(mb), counter=int(rounds), global_MB=all_mb,
                         elapsed_s=wall, outside_timer_s=round(wall-timer, 5)))
    if len({(r['digest'], r['global_MB']) for r in rows}) != 1 or abs(
            sum(r['sent_MB'] for r in rows) - all_mb) > .0001:
        raise ValueError('public result or aggregate mismatch')
    return rows


def run(folder, start):
    result = {}
    for n, epoch in [(8, start), (9, start+135)]:
        rows = compare(folder, n, epoch)
        end = epoch + max(r['elapsed_s'] for r in rows)
        samples = []
        for line in (folder/'transport8.log').read_text().splitlines():
            t, rtt, *_ = line.split()
            if epoch <= int(t) <= end and rtt.startswith('rtt:'):
                samples.append(float(rtt[4:].split('/')[0]))
        result[n] = dict(start=epoch, seats=rows, B_tunnel_tcp_srtt_ms_median=median(samples),
                         n_samples=len(samples))
    if result[8]['seats'][0]['digest'] == result[9]['seats'][0]['digest']:
        raise ValueError('same public test header')
    return result


if __name__ == '__main__':
    print(json.dumps(run(Path(sys.argv[1]), int(sys.argv[2])), indent=2, allow_nan=False))
