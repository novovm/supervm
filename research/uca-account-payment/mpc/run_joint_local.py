"""Run actual Rep4 players for the isolated joint-admission test."""

import argparse
import hashlib
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile
import time


def loopback_port():
    for _ in range(48):
        sockets = []
        base = 20000 + secrets.randbelow(20000)
        try:
            for number in range(base, base + 4):
                with socket.socket() as probe:
                    # Reserve the group together until all four are checked.
                    probe.bind(("127.0.0.1", number))
                    sockets.append(probe.dup())
            return base
        except OSError:
            pass
        finally:
            for probe in sockets:
                probe.close()
    raise RuntimeError("no loopback port group available")


def run(home, inputs, drop_last, program="hidden_joint"):
    if program not in ("hidden_joint", "hidden_query_joint", "h3_fee"):
        raise ValueError("unknown arithmetic program")
    for line in Path(__file__).with_name(program + ".sha256").read_text().splitlines():
        expected, name = line.split(maxsplit=1)
        with (home / name).open("rb") as artifact:
            measured = hashlib.file_digest(artifact, "sha256").hexdigest()
        if measured != expected:
            raise RuntimeError("unrecognized Rep4 artifact")
    with tempfile.TemporaryDirectory(prefix="nov-rep4-", dir=home.parent) as directory:
        run_dir = Path(directory)
        (run_dir / "Programs").symlink_to(home / "Programs", target_is_directory=True)
        keys = run_dir / "Player-Data"
        keys.mkdir(mode=0o700)
        for name in (home / "Player-Data").iterdir():
            if name.suffix in (".key", ".pem", ".0"):
                (keys / name.name).symlink_to(name)
        for index, line in enumerate(inputs):
            path = keys / f"Input-P{index}-0"
            path.write_text(line + "\n", encoding="ascii")
            path.chmod(0o600)

        executable = home / "bin" / "Linux-adx" / "rep4-ring-party.x"
        base = loopback_port()
        processes = []
        try:
            for index in range(3 if drop_last else 4):
                processes.append(subprocess.Popen(
                    [str(executable), str(index), program, "-pn", str(base),
                     "-h", "127.0.0.1", "-OF", "."],
                    cwd=run_dir, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                ))
            results = []
            deadline = time.monotonic() + (2.5 if drop_last else 20)
            for process in processes:
                stdout, _ = process.communicate(timeout=max(0, deadline - time.monotonic()))
                lines = [line for line in stdout.splitlines() if line.startswith("joint ")]
                if process.returncode != 0 or len(lines) != 1:
                    raise RuntimeError("Rep4 party failed or did not publish one result")
                results.append(lines[0])
            if len(results) != 4:
                raise RuntimeError("Rep4 participant missing")
            return results
        finally:
            for process in processes:
                if process.poll() is None:
                    process.kill()
                process.wait()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("home", type=Path)
    parser.add_argument("--drop-last", action="store_true")
    args = parser.parse_args()
    data = [line.strip() for line in sys.stdin]
    if len(data) != 4 or any(len(line.split()) != 40 for line in data):
        raise ValueError("expected four fixed-size inputs")
    try:
        results = run(args.home.resolve(), data, args.drop_last)
    except (RuntimeError, subprocess.TimeoutExpired) as error:
        print(f"rep4 unavailable: {type(error).__name__}", file=sys.stderr)
        return 4
    for index, result in enumerate(results):
        print(f"party {index} {result}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
