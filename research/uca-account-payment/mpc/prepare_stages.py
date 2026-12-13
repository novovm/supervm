"""Produce two freshly pinned diagnostic runs. No transport or signing capability."""
from prepare_round_pair import BASE, SHA, compile_trial
from pathlib import Path
import sys
import os
import zipfile


def build(label, root, program):
    files, parts = compile_trial(label, program, root)
    code = files['arithmetic_lab.py'].decode()
    a = code.index('result = subprocess.run(command, cwd=folder, stdin=subprocess.DEVNULL,')
    b = code.index('except subprocess.TimeoutExpired as exc:', a)
    code = code[:a] + 'result = timed_player(command, folder, start, args.timeout)\n        ' + code[b:]
    code = code.replace('def execute(args):', (BASE / 'lab_timing.py').read_text() + '\n\ndef execute(args):')
    compile(code, '<launcher>', 'exec')
    files['arithmetic_lab.py'] = code.encode()
    return files, parts


if __name__ == '__main__':
    os.umask(0o077)
    out = Path(sys.argv[1])
    out.mkdir(mode=0o700)
    trials = {'10': build('10', Path(sys.argv[2]), 'apfl_carry'),
              '11': build('11', Path(sys.argv[3]), 'apfl_cmp4')}
    for i in range(4):
        path = out / f'P{i}-stages.zip'
        with zipfile.ZipFile(path, 'x', compression=zipfile.ZIP_DEFLATED) as z:
            z.writestr('common10/stage_links.py', (BASE/'stage_links.py').read_bytes())
            for label, (files, parts) in trials.items():
                for name, data in files.items():
                    z.writestr(f'common{label}/{name}', data)
                z.writestr(f'seat-{i}/vector{label}.json', parts[i])
        print(path.name, SHA(path.read_bytes()))
