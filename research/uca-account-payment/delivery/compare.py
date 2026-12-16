"""Windows H3 qualification only. All three modes receive identical ephemeral inputs."""
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
from pathlib import Path
from secrets import token_bytes
from subprocess import PIPE, Popen
from time import monotonic, sleep
import sys
import ctypes

import psutil
from test_vectors import vector


def available():
    # MEMORYSTATUSEX. ullAvailPageFile reports remaining process commit capacity.
    class Memory(ctypes.Structure):
        _fields_ = [("length", ctypes.c_uint32), ("load", ctypes.c_uint32)] + [
            (key, ctypes.c_uint64) for key in
            ("phys", "free_phys", "commit", "free_commit", "virtual", "free_virtual", "extended")]
    status = Memory()
    status.length = ctypes.sizeof(status)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
        raise ctypes.WinError()
    return min(status.free_phys, status.free_commit)


def run(exe, mode, payload):
    started = monotonic()
    peak = 0
    with Popen([exe, mode], stdin=PIPE, stdout=PIPE) as child:
        monitor = psutil.Process(child.pid)
        with ThreadPoolExecutor() as pool:
            task = pool.submit(child.communicate, payload)
            while not task.done():
                try:
                    peak = max(peak, monitor.memory_info().peak_wset)
                except psutil.NoSuchProcess:
                    break
                sleep(.02)
            result = task.result()[0]
        if child.returncode:
            raise RuntimeError(mode)
    print(mode, "wall_ms", round((monotonic()-started)*1000), "peak_wset", peak,
          "bytes", len(result), "sha256", sha256(result).hexdigest())
    return result, peak


def check_joint(exe, frame):
    with Popen([exe, "bench-check"], stdin=PIPE, stdout=PIPE) as child:
        def check(buf, valid):
            child.stdin.write(len(buf).to_bytes(4, "big") + buf)
            child.stdin.flush()
            got, us = child.stdout.readline().split()
            if got != (b"true" if valid else b"false"):
                raise ValueError("unexpected verification result")
            if valid:
                print("joint_verify_us", int(us))
        check(frame, True)
        check(frame, True)
        check(frame[144:288]+frame[:144]+frame[288:], False)
        for i in range(3):
            for field in (48, 80, 112):
                bad = bytearray(frame)
                bad[144*i+field] ^= 1
                check(bad, False)
        check(frame[:-1], False)
        check(frame+b"\x00", False)
        check(frame[:-1]+bytes([frame[-1]^1]), False)
        check(frame, True)
        child.stdin.close()
        if child.wait():
            raise ValueError("joint verifier failed")
        print("joint negatives=13")


def main(exe, fixed):
    print("compare_sha256", sha256(exe.read_bytes()).hexdigest())
    aad = token_bytes(40)
    pairs = [vector(aad, amount, i+1) for i, amount in enumerate((10**9, 47999000000, 1000000))]
    payload = b"".join(v for v, _ in pairs)
    expected = b"".join(v for _, v in pairs)
    print("public_sha256", sha256(expected).hexdigest())
    serial, peak = run(exe, "prove", payload)
    for mode in ("prove", "fixed", "bench-joint", "bench-parallel"):
        target = fixed if mode == "fixed" else exe
        if mode == "fixed":
            print("fixed_sha256", sha256(fixed.read_bytes()).hexdigest())
        # Reserve a full additional serial working set above worst-case concurrent copies.
        if mode.startswith("bench-") and available() < (len(pairs)+1)*peak:
            print("insufficient headroom", mode)
            continue
        frame = serial if mode == "prove" else run(target, "prove" if mode == "fixed" else mode, payload)[0]
        if mode == "bench-joint":
            if frame[:432] != expected:
                raise ValueError("joint public inputs differ")
            check_joint(exe, frame)
        else:
            if len(frame) != 147792 or b"".join(frame[i:i+144] for i in range(0, len(frame), 49264)) != expected:
                raise ValueError("independent public inputs differ")
            if run(target, "verify", frame)[0] != b"verified\n":
                raise ValueError("independent verification failed")


if __name__ == "__main__":
    main(*(Path(arg).resolve(strict=True) for arg in sys.argv[1:]))
