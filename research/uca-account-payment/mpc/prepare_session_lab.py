"""One-shot isolated seven-step experiment. No account or admission inputs."""
import json
import os
from pathlib import Path
import sys
import zipfile
from prepare_stages import build, SHA
from prepare_arithmetic_lab import vectors
from apfl_session import CASES

CHECK = r'''        expected_rows = [["joint", str(int(kind=="valid"))]+row.split()[:16]
                         for row,kind in zip(text.splitlines(), SESSION)]
        require(lines == expected_rows, "session mismatch")
        samples = re.findall(rb"^Stopped timer 1 at ([0-9.eE+-]+) \(([0-9.eE+-]+) MB, (\d+) rounds,",
                             result.stdout + b"\n" + result.stderr, re.M)
        require(len(samples)==len(SESSION), "timer count")
        last = volume = count = 0
        for i, (t, mb, n) in enumerate(samples):
            t, mb, n = float(t), float(mb), int(n)
            require(last < t <= elapsed+.01 and mb > volume and n-count==38, "invalid timer")
            print(f"STEP {i} {SESSION[i]} seconds={t-last:.7f} MB={mb-volume:.8f} rounds={n-count}")
            last, volume, count = t, mb, n
        expected = 1
        print("RESULT valid",digest(json.dumps(lines).encode()))
'''


def generate(root, dest):
    files, _ = build("13", root, "apfl_session")
    rows = [[p["cases"][case] for p in vectors()] for case in CASES]
    parts = []
    for party, seat in enumerate(zip(*rows)):
        for lo, hi in ((0, 16), (64, 272), (272, 328), (328, 448)):
            if len({tuple(line.split()[lo:hi]) for line in seat}) != len(CASES):
                raise ValueError("session material repeated")
        parts.append(json.dumps(dict(party=party, cases=dict(valid="\n".join(seat)))).encode())
    code = files['arithmetic_lab.py'].decode()
    code = (code[:code.index("PINS = ")]+"SESSION = "+repr(CASES)+"\nPINS = "+
            repr(tuple(map(SHA, parts))) + code[code.index("\nARTIFACTS ="):])
    code = code.replace('len(text.split()) == 448',
                        'case=="valid" and len(text.splitlines())==len(SESSION) and '
                        'all(len(line.split())==448 for line in text.splitlines())')
    code = code[:code.index("        expected = int(args.case")] + CHECK + code[code.rindex("        for line in result.stderr.splitlines():"):]
    compile(code, '<session>', 'exec')
    files['arithmetic_lab.py'] = code.encode()
    dest.mkdir(mode=0o700)
    for i, part in enumerate(parts):
        path = dest/f'P{i}-13.zip'
        with zipfile.ZipFile(path, 'x', compression=zipfile.ZIP_DEFLATED) as z:
            for name, data in files.items():
                z.writestr('common13/'+name, data)
            z.writestr(f'seat-{i}/vector13.json', part)
        print(path.name, SHA(path.read_bytes()))


if __name__ == '__main__':
    os.umask(0o077)
    generate(Path(sys.argv[1]), Path(sys.argv[2]))
