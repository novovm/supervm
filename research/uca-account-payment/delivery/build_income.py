"""Build only the operator/state qualification with the existing Windows caches."""
from pathlib import Path
from subprocess import run
import sys

root = Path("D:/WEB3_AI/AOEM/target-c-hpke-kdf-test/delivery-native")
deps = Path("D:/nov-b2-minimal-target/release/build")
debug = Path("D:/WEB3_AI/SUPERVM/target/runtime-rebuild/debug/build")
src = Path(sys.argv[1]) / "crates/ffi/aoem-ffi/src/public_product.rs"


def build(name, args):
    path = root / name
    path.write_bytes("\n".join(map(str, args)).encode())
    run(["rustc", "@" + str(path)], check=True)


def links(lib, pin, cache=deps):
    return [
        "--extern",
        lib.replace("-", "_")
        + "="
        + str(next((cache / lib / pin / "out").glob("*.rlib"))),
    ]


def search(base):
    return [x for d in base.glob("*/*/out") for x in ["-L", "dependency=" + str(d)]]


common = ["--edition=2021", "-C", "opt-level=3", *search(deps)]
op = (
    common
    + links("num-bigint", "2b813714130e36b5")
    + links("rayon", "43726c03fcebd4ca")
    + [src]
)
build("operator-test.args", op + ["--test", "-o", root / "product_test.exe"])
run([root / "product_test.exe"], check=True)
lib = root / "libpublic_product.rlib"
build("operator.args", op + ["--crate-type=rlib", "-o", lib])
projection = Path(sys.argv[1]) / "crates/optional/zkvm-executor/src/halo2_backend/projection.rs"
build("projection.args", common + ["--crate-type=rlib", projection, "-o", root / "libprojection.rlib"])
build(
    "income-state.args",
    common
    + search(debug)
    + links("anyhow", "0184fb9b0e53a96b", debug)
    + links("sha2", "a97299e68d0573b5")
    + links("ff", "cb11ba6d245d85db")
    + links("pasta_curves", "8dcd664cf5f1d2a6")
    + links("novovm-exec", "1f8d75180e874ac9", debug)
    + links("novovm-protocol", "01be9d0d6003b6a1", debug)
    + [
        "--extern",
        "public_product=" + str(lib),
        "--extern",
        "halo2_poseidon=" + str(root / "libhalo2_poseidon.rlib"),
        "--extern",
        "projection=" + str(root / "libprojection.rlib"),
        "income_state.rs",
        "-o",
        root / "income_state.exe",
    ],
)
