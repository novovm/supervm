"""Build the H3 qualification bridge from a pinned AOEM source archive.

Windows only. Uses the existing AOEM cache. No changes to any AOEM checkout.
Only the ten-slot offline vector length precondition and timing sink change.
The circuit, parameters, verifier and signature domain are untouched.
"""
import hashlib
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

REV = "bced3b0d7881f8fbead1072db9201666e8d968a3"


def build(repo, cache):
    folders = ["tools/aoem-six-vector", "crates/optional/zkvm-executor",
               "third_party/halo2_proofs", "crates/backend/aoem-backend-gpu"]
    archive = subprocess.check_output(
        ["git", "-C", repo, "archive", "--format=zip", REV, *folders])
    with tempfile.TemporaryDirectory(dir=cache) as scratch:
        src = Path(scratch)
        with zipfile.ZipFile(io.BytesIO(archive)) as z:
            z.extractall(src)
        policy = (src / folders[1] / "src/halo2_backend/nov_b2_payment"
                  / "public_policy_qualification.rs")
        code = policy.read_text(encoding="utf8")
        old = 'witness.input_path.len() == S, "requires full-depth vector"'
        new = ('witness.input_path.len() == S || (S == 10 && '
               '(1..=10).contains(&witness.input_path.len())), "invalid path"')
        if code.count(old) != 1:
            raise ValueError("unexpected AOEM source")
        code = code.replace(old, new).replace('println!("offline_cpu_', 'eprintln!("offline_cpu_')
        policy.write_bytes(code.encode())
        tool = src / folders[0]
        (tool / "ten.rs").write_bytes(Path(__file__).with_name("ten_payment.rs").read_bytes())
        manifest = tool / "Cargo.toml"
        manifest.write_bytes(manifest.read_bytes().replace(b"aoem-ten-vector", b"h3-ten-payment"))
        env = dict(os.environ, CARGO_TARGET_DIR=str(cache), CARGO_INCREMENTAL="0",
                   CARGO_BUILD_BUILD_DIR=str(cache))
        subprocess.run(["cargo", "build", "--release", "--locked", "--offline",
                        "--features", "ten-offline", "--bin", "h3-ten-payment"],
                       cwd=tool, env=env, check=True)
        exe = cache / "release/h3-ten-payment.exe"
        print(exe, hashlib.sha256(exe.read_bytes()).hexdigest().upper())


if __name__ == "__main__":
    build(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(strict=True))
