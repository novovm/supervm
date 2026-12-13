"""Build four private, single-use arithmetic lab deliveries, never for admission."""
import hashlib
import json
from pathlib import Path
import os
import sys
import zipfile

from prepare_arithmetic_lab import vectors

BASE = Path(__file__).resolve().parent
SHA = lambda data: hashlib.sha256(data).hexdigest()


def compile_trial(label, program, source):
    manifest = program + '.sha256'
    raw = (source / manifest).read_bytes().replace(b'\r\n', b'\n')
    if raw != (BASE / manifest).read_bytes().replace(b'\r\n', b'\n'):
        raise ValueError("manifest mismatch")
    files = {manifest: raw}
    for row in raw.decode().splitlines():
        pin, name = row.split()
        data = (source / name).read_bytes()
        if SHA(data) != pin:
            raise ValueError('artifact changed')
        if name.startswith('Programs/'):
            files[name] = data
    parts = [json.dumps(item, separators=(',', ':')).encode() for item in vectors()]
    code = (BASE / 'arithmetic_lab.py').read_text()
    pins = tuple(map(SHA, parts))
    code = (code[:code.index('PINS = (')] + 'PINS = ' + repr(pins)
            + '\nARTIFACTS = ' + repr(SHA(raw)) + code[code.index('\nCASES ='):])
    for old, new in [('hidden_query_joint', program), ('"common"', '"common'+label+'"'),
                     ('"vector.json"', '"vector'+label+'.json"'), ('"-OF", "."', '"-OF", ".", "-v"')]:
        if old not in code:
            raise ValueError('launcher schema changed')
        code = code.replace(old, new)
    files['arithmetic_lab.py'] = code.encode()
    return files, parts


if __name__ == '__main__':
    os.umask(0o077)
    out = Path(sys.argv[1])
    out.mkdir(mode=0o700)
    trials = [compile_trial('8', 'apfl_carry', Path(sys.argv[2])),
              compile_trial('9', 'hidden_query_joint', Path(sys.argv[3]))]
    for i in range(4):
        path = out / f'P{i}.zip'
        with zipfile.ZipFile(path, 'x', compression=zipfile.ZIP_DEFLATED) as z:
            for label, (files, parts) in zip('89', trials):
                for name, data in files.items():
                    z.writestr(f'common{label}/{name}', data)
                z.writestr(f'seat-{i}/vector{label}.json', parts[i])
        print(path.name, SHA(path.read_bytes()))
