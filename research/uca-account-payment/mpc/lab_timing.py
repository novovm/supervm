"""Timestamp public MP-SPDZ diagnostics at pipe arrival. Never log inputs."""
import selectors
import subprocess, re, time, os


def timed_player(command, folder, start, timeout):
    markers = ((b'Trying to run ', 'vm'), (b'Setup took ', 'setup_end'),
               (b'Compiler:', 'tape_end'), (b'Spent ', 'threads_end'),
               (b'Communication details:', 'costs'), (b'CPU time = ', 'cpu'),
               (b'Time = ', 'time'), (b'Global data sent = ', 'global'))
    marks = {}
    with selectors.DefaultSelector() as sel, subprocess.Popen(
            command, cwd=folder, stdin=subprocess.DEVNULL, env={},
            stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        streams = {proc.stdout: bytearray(), proc.stderr: bytearray()}
        for stream in streams:
            sel.register(stream, selectors.EVENT_READ)
        try:
            pending = b''
            while sel.get_map():
                left = start + timeout - time.monotonic()
                if left <= 0:
                    raise subprocess.TimeoutExpired(command, timeout, bytes(streams[proc.stdout]))
                for key, _ in sel.select(left):
                    chunk = os.read(key.fd, 65536)
                    stamp = time.monotonic() - start
                    if not chunk:
                        sel.unregister(key.fileobj)
                        continue
                    streams[key.fileobj].extend(chunk)
                    if key.fileobj is proc.stderr:
                        *lines, pending = (pending + chunk).split(b'\n')
                        for line in lines:
                            for prefix, label in markers:
                                if line.startswith(prefix):
                                    marks.setdefault(label, stamp)
            rc = proc.wait(timeout=max(0, start + timeout - time.monotonic()))
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
        marks['exit'] = time.monotonic() - start
        result = subprocess.CompletedProcess(command, rc, bytes(streams[proc.stdout]),
                                             bytes(streams[proc.stderr]))
    if not rc:
        print('MARKS ' + ' '.join(f'{key}={value:.6f}' for key, value in marks.items()))
        for line in result.stderr.splitlines():
            if len(line) < 170 and re.fullmatch(
                    rb'Setup took [0-9.e+-]+ seconds\.|(?:Passing around|Sending directly|Sending/receiving) [0-9.e+-]+ MB in \d+ rounds, taking [0-9.e+-]+ seconds', line):
                print(line.decode('ascii'))
    return result
