"""Read only public diagnostics from the pinned one-shot and seven-step trials."""
from pathlib import Path
from compare_round_pair import match, NUM
from apfl_session import CASES
import sys
import json


def trial(folder, label, epoch):
    rows = []
    for i in range(4):
        lines = (folder/f'P{i}-{label}.log').read_text(encoding='ascii').splitlines()
        match(f'ARITH_ONLY ready P{i} case=valid start={epoch} no_admission=true', lines[0])
        setup, = match('Setup took '+NUM+r' seconds\.', lines[2])
        result, = match(r'RESULT valid ([0-9a-f]{64})', next(x for x in lines if x.startswith('RESULT ')))
        sent, rounds = match('Data sent = '+NUM+rf' MB in ~(\d+) rounds \(party {i} only\)', lines[-3])
        total, = match('Global data sent = '+NUM+r' MB \(all parties\)',lines[-2])
        wall, = match(f'ARITH_ONLY P{i} case=valid bit=1 elapsed_s='+NUM+' signatures=0 admission=false',lines[-1])
        steps = [x for x in lines if x.startswith('STEP ')]
        expected = CASES if label==13 else ()
        if len(steps)!=len(expected) or int(rounds)!=38*max(1,len(expected)):
            raise ValueError('incomplete run')
        step_s = []
        for j, case in enumerate(expected):
            sec, mb = match(f'STEP {j} {case} seconds='+NUM+' MB='+NUM+' rounds=38',steps[j])
            if not 0 < float(sec) < 120 or not 0 < float(mb) < float(total):
                raise ValueError('step counters')
            step_s.append(float(sec))
        if not 0 < float(setup)+sum(step_s) <= float(wall)+.01 <=120.01:
            raise ValueError('invalid elapsed')
        rows.append(dict(seat=i, digest=result, setup=float(setup), seconds=step_s,
                         wall=float(wall), sent=float(sent), total=float(total)))
    if len({(r['digest'],r['total']) for r in rows})!=1 or abs(sum(r['sent'] for r in rows)-rows[0]['total'])>.0001:
        raise ValueError('four-party mismatch')
    return rows


if __name__=='__main__':
    print(json.dumps([trial(Path(sys.argv[1]),n,t) for n,t in [(12,1797192840),(13,1797192970)]],indent=2))
