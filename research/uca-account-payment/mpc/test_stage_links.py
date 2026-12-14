"""Exercise twelve directed TLS controls in a disposable loopback-only netns."""
import asyncio
import hashlib
from pathlib import Path
import os
import subprocess
import sys
import tempfile
import time

from compare_stages import links
import stage_links


def test(ssl_script):
    if os.getuid() == 0 or {r.split(':')[0].strip() for r in Path('/proc/net/dev').read_text().splitlines()[2:]} != {'lo'}:
        raise RuntimeError('need an isolated loopback-only nonroot namespace')
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        subprocess.run(['bash', str(ssl_script), '4'], cwd=folder, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        peers = b'192.168.71.101:49080\n192.168.71.58:49081\n192.168.71.59:15402\n192.168.71.109:49083\n'
        certs = [(folder/f'Player-Data/P{i}.pem').read_bytes() for i in range(4)]
        children = []
        try:
            start = int(time.time())+5
            for i in range(4):
                home = folder/f'P{i}'
                (home/'tls').mkdir(parents=True)
                (home/'peers.txt').write_bytes(peers)
                for j, cert in enumerate(certs):
                    (home/f'tls/P{j}.pem').write_bytes(cert)
                (folder/f'Player-Data/P{i}.key').rename(home/f'tls/P{i}.key')
                runner = stage_links.__file__
                with (folder/f'P{i}-links.log').open('xb') as log:
                    children.append(subprocess.Popen([sys.executable, '-I', '-B', '-c',
                        'import runpy,asyncio,sys; f=runpy.run_path(sys.argv[1])["measure"];'
                        'f.__globals__["CERTS"]=sys.argv[2];asyncio.run(f(int(sys.argv[3]),int(sys.argv[4])))',
                        runner, hashlib.sha256(b''.join(certs)).hexdigest(), str(i), str(start)],
                        cwd=home, stdout=log))
            for child in children:
                if child.wait(timeout=16):
                    raise RuntimeError('failed TLS control')
            print(len(links(folder)), 'directions, local only')
        finally:
            for child in children:
                if child.poll() is None:
                    child.kill()
                    child.wait()


if __name__ == '__main__':
    test(Path(sys.argv[1]).resolve())
