"""Use the identical Halo2 and optimization flags as build.py --compare."""
from pathlib import Path
import subprocess
import hashlib

work = Path("D:/WEB3_AI/AOEM/target-c-hpke-kdf-test/delivery-native")
work.mkdir(exist_ok=True)
deps = Path("D:/nov-b2-minimal-target/release/build")
args = (work.parent / "delivery-compare/build.args").read_text().splitlines()[:-3]
for lib, pin in [
    ("ff", "cb11ba6d245d85db"),
    ("group", "b26bd5c2b321ff33"),
    ("bitvec", "1cab27ef1a2f3748"),
    ("pasta_curves", "8dcd664cf5f1d2a6"),
]:
    args.extend(
        ["--extern", f"{lib}=" + str(deps / lib / pin / "out" / f"lib{lib}-{pin}.rlib")]
    )


def compile_rust(extra):
    (work / "native.args").write_bytes("\n".join(args + extra).encode())
    subprocess.run(["rustc", "@native.args"], cwd=work, check=True)


src = next(
    (Path.home() / ".cargo/registry/src").glob("*/halo2_poseidon-0.1.0/src/lib.rs")
)
compile_rust(["--crate-name", "halo2_poseidon", "--crate-type", "rlib", str(src)])
exe = work / "native.exe"
compile_rust(
    [
        "--extern",
        "halo2_poseidon=libhalo2_poseidon.rlib",
        str(Path("native.rs").resolve()),
        "-o",
        str(exe),
    ]
)
print(exe, hashlib.sha256(exe.read_bytes()).hexdigest())
