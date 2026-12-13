"""Verify unsigned Rep4 timings only."""
from pathlib import Path
import json
import sys
from tempfile import TemporaryDirectory
from compare_round_pair import NUM, compare, match


def profile(folder, run, start):
    extras = []
    with TemporaryDirectory() as tmp:
        for i in range(4):
            lines = (folder/f'P{i}-{run}.log').read_text(encoding='ascii').splitlines()
            ready, markers, setup, *tail = lines
            names = 'vm setup_end tape_end threads_end costs cpu time global exit'.split()
            values = match('MARKS ' + ' '.join(k + '=' + NUM for k in names), markers)
            times = list(map(float, values))
            if sorted(times) != times:
                raise ValueError('non-monotonic clock')
            vm, init, tape, threads, costs, cpu, summary, glob, done = times
            setup_s = float(match('Setup took ' + NUM + r' seconds\.', setup)[0])
            counters = {}
            while tail and not tail[0].startswith('RESULT '):
                name, mb, count, duration = match(
                    '(Passing around|Sending directly|Sending/receiving) ' + NUM +
                    r' MB in (\d+) rounds, taking ' + NUM + ' seconds', tail.pop(0))
                if name in counters:
                    raise ValueError('duplicate communication metric')
                counters[name] = dict(MB=float(mb), counter=int(count), seconds=float(duration))
            (Path(tmp)/f'P{i}-{run}.log').write_text('\n'.join([ready, *tail]))
            extras.append(dict(vm_s=vm, through_setup_s=init, internal_setup_s=setup_s,
                               tape_s=tape-init, threads_end_s=threads-tape,
                               to_summary_s=summary-threads, global_stats_s=glob-summary,
                               after_stats_s=done-glob, exit_s=done, operations=counters))
        rows = compare(Path(tmp), run, start)
    for row, extra in zip(rows, extras):
        if abs(extra['exit_s']-row['elapsed_s']) > .1:
            raise ValueError('inconsistent wall clock')
        # NamedCommStats::print omits entries with zero sent bytes.
        ops = extra['operations'].values()
        extra['unlisted_counter'] = row['counter'] - sum(op['counter'] for op in ops)
        if abs(sum(op['MB'] for op in ops) - row['sent_MB']) > .0001:
            raise ValueError('inconsistent operation bytes')
        if extra['unlisted_counter'] < 0:
            raise ValueError('inconsistent counter total')
        row.update(extra)
    return rows


def link_samples(folder):
    pairs = {}
    for i in range(4):
        for line in (folder/f'P{i}-links.log').read_text(encoding='ascii').splitlines():
            peer, tcp, tls, echo = match(
                rf'LINK {i} ([0-3]) tcp_ms=' + NUM + ' tls_ms=' + NUM + ' echo_ms=' + NUM, line)
            key = f'{i}-{peer}'
            if i == int(peer) or key in pairs:
                raise ValueError('unexpected peer')
            pairs[key] = dict(tcp_ms=float(tcp), tls_ms=float(tls), echo_ms=float(echo))
    return pairs


def links(folder):
    pairs = link_samples(folder)
    if len(pairs) != 12:
        raise ValueError('missing directed pair')
    return pairs


if __name__ == '__main__':
    folder = Path(sys.argv[1])
    observed = link_samples(folder)
    missing = sorted({f'{a}-{b}' for a in range(4) for b in range(4) if a != b} - observed.keys())
    results = {'links': observed, 'missing_directions': missing, 'links_complete': not missing}
    seen = set()
    for pair in sys.argv[2:]:
        run, start = map(int, pair.split('@'))
        rows = profile(folder, run, start)
        if run in results or rows[0]['digest'] in seen:
            raise ValueError('duplicate run or public header')
        seen.add(rows[0]['digest'])
        results[run] = rows
    print(json.dumps(results, indent=2, allow_nan=False))
