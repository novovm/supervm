"""Four-seat transport controls on the pinned arithmetic roster. No MP-SPDZ input."""
import asyncio
import hashlib
import os
from pathlib import Path
import ssl
import sys
import time

PEERS = 'ed22d4f1183a8b4f34d9193fcc35b8ea8cd597ddde3cd21f70ed402fff454a6b'
CERTS = '0ec9d2cd0a313758a004927e62e41ed28a1e35fca94e7f714feb2597594f3fa7'


def require(condition):
    if not condition:
        raise ValueError('link control refused')


async def measure(me, epoch):
    require(me in range(4) and os.getuid() != 0 and 0 < epoch-time.time() < 3600)
    data = Path('peers.txt').read_bytes()
    certs = [Path(f'tls/P{i}.pem').read_bytes() for i in range(4)]
    require(hashlib.sha256(data).hexdigest() == PEERS)
    require(hashlib.sha256(b''.join(certs)).hexdigest() == CERTS)
    pins = [ssl.PEM_cert_to_DER_cert(x.decode()) for x in certs]
    require(len(set(pins)) == 4)
    peers = [(h, int(p)) for h, p in (line.split(':') for line in data.decode().splitlines())]
    seen = set()
    complete = asyncio.Event()
    prefix = b'NOV/LAB/LINK/' + epoch.to_bytes(8, 'big')

    def context(server):
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER if server else ssl.PROTOCOL_TLS_CLIENT)
        if not server:
            ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_REQUIRED
        ctx.load_verify_locations(cadata=b''.join(certs).decode())
        ctx.load_cert_chain(f'tls/P{me}.pem', f'tls/P{me}.key')
        return ctx

    def identity(writer):
        return pins.index(writer.get_extra_info('ssl_object').getpeercert(True))

    async def accept(reader, writer):
        try:
            i = identity(writer)
            require(i != me and i not in seen)
            request = prefix + bytes([i, me])
            require(await asyncio.wait_for(reader.readexactly(len(request)), 3) == request)
            writer.write(prefix + bytes([me, i]))
            await writer.drain()
            seen.add(i)
            if len(seen) == 3:
                complete.set()
        finally:
            writer.close()

    client = context(False)

    async def call(i):
        start = time.monotonic()
        reader, writer = await asyncio.open_connection(*peers[i])
        try:
            tcp = time.monotonic()
            await writer.start_tls(client, server_hostname=peers[i][0], ssl_handshake_timeout=4)
            require(identity(writer) == i)
            tls = time.monotonic()
            writer.write(prefix + bytes([me, i]))
            await writer.drain()
            reply = prefix + bytes([i, me])
            require(await reader.readexactly(len(reply)) == reply)
            end = time.monotonic()
            print(f'LINK {me} {i} tcp_ms={(tcp-start)*1000:.3f} tls_ms={(tls-tcp)*1000:.3f} '
                  f'echo_ms={(end-tls)*1000:.3f}', flush=True)
        finally:
            writer.close()

    await asyncio.sleep(max(0, epoch-time.time()-3))
    async with await asyncio.start_server(accept, '0.0.0.0', peers[me][1], ssl=context(True)):
        await asyncio.sleep(max(0, epoch-time.time()))
        require(abs(epoch-time.time()) < 1)
        await asyncio.wait_for(asyncio.gather(complete.wait(), *(
            call(i) for i in range(4) if i != me)), 8)
        await asyncio.sleep(1)


if __name__ == '__main__':
    asyncio.run(measure(int(sys.argv[1]), int(sys.argv[2])))
