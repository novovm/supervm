"""Use the identical Halo2 and optimization flags as build.py --compare."""
from pathlib import Path
import subprocess
import hashlib, sys, shutil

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


cycle = "--cycle" in sys.argv
account = cycle or "--account" in sys.argv
android = "--android" in sys.argv
if android:
    assert "--bridge" in sys.argv or account or "--columns" in sys.argv
    target = "aarch64-linux-android"
    deps = Path("D:/nov-b2-minimal-target-android") / target / "release/build"
    work = work.parent / "delivery-native-android"
    work.mkdir(exist_ok=True)
    linker = Path(
        "D:/Android/Sdk/ndk/28.2.13676358/toolchains/llvm/prebuilt/windows-x86_64/bin/aarch64-linux-android26-clang.cmd"
    )
    args = [
        "--edition=2021",
        "-C",
        "opt-level=3" if "--linked-opt" in sys.argv else "opt-level=2",
        "--target",
        target,
        "-C",
        f"linker={linker}",
    ]
    for folder in [
        *deps.glob("*/*/out"),
        *Path("D:/nov-b2-android-target/release/build").glob("*/*/out"),
        *Path("D:/nov-b2-minimal-target-android/release/build").glob("*/*/out"),
    ]:
        args.extend(["-L", "dependency=" + str(folder)])
    for lib, pin in [
        ("ff", "f852ba58a7042b89"),
        ("group", "f980aad09350c5be"),
        ("bitvec", "bd1818b704e2dbd6"),
        ("pasta_curves", "2e59418890eeae43"),
        ("sha2", "caf5093bae0d1db9"),
        ("rand_core", "4990ceade8d0a58d"),
        ("zeroize", "08e9ace7d12ca2f3"),
        ("halo2_proofs", "77fc1b7ba9b3b49d"),
    ]:
        args.extend(
            [
                "--extern",
                f"{lib}=" + str(deps / lib / pin / "out" / f"lib{lib}-{pin}.rlib"),
            ]
        )


def compile_rust(extra):
    (work / "native.args").write_bytes("\n".join(args + extra).encode())
    subprocess.run(["rustc", "@native.args"], cwd=work, check=True)


if "--columns" in sys.argv:
    import os
    if set(sys.argv[1:]) - {"--columns", "--android", "--linked-opt"}:
        raise ValueError("column qualification is standalone and unsigned")
    kernel = (Path(os.environ["AOEM_MOBILE_SRC"])
              / "crates/optional/zkvm-executor/src/halo2_backend/encrypted_columns.rs")
    shutil.copyfile(kernel, work / kernel.name)
    shutil.copyfile(kernel.with_name("sparse_columns.rs"), work / "sparse_columns.rs")
    shutil.copyfile(kernel.with_name("projection.rs"), work / "projection.rs")
    shutil.copyfile("columns.rs", work / "columns.rs")
    exe = work / "columns.exe"
    compile_rust(["columns.rs", "-o", str(exe)])
    print(exe, hashlib.sha256(exe.read_bytes()).hexdigest())
    sys.exit(0)

src = next(
    (Path.home() / ".cargo/registry/src").glob("*/halo2_poseidon-0.1.0/src/lib.rs")
)
if "--mobile-key" in sys.argv:
    import os

    assert android and "--arm-fast" in sys.argv and "--mobile-vk" in sys.argv
    root = Path(os.environ["AOEM_MOBILE_SRC"]) / "third_party/halo2_proofs/src/lib.rs"
    if not args[-1].startswith("halo2_proofs=") or args[-2] != "--extern":
        raise RuntimeError("expected cached Halo2 dependency")
    del args[-2:]
    if "--pkl110" in sys.argv:
        args += ["-C", "target-cpu=cortex-a76"]
    extra = [
        "--crate-name",
        "halo2_proofs",
        "--crate-type",
        "rlib",
        "--cfg",
        'feature="mobile-pk"',
        "--cfg",
        'feature="multicore"',
        "--cfg",
        'feature="batch"',
        "-C",
        "target-feature=+aes,+sha2,+lse",
    ]
    for dep, pin in [
        ("maybe-rayon", "9087554c59790d2d"),
        ("indexmap", "c2ae7094fd5a3ce7"),
        ("tracing", "6b9ba8583a3c59c5"),
        ("blake2b_simd", "9764d4e3a2850621"),
        ("num-bigint", "761089d6488a3ce8"),
    ]:
        name = dep.replace("-", "_")
        extra += [
            "--extern",
            name + "=" + str(deps / dep / pin / "out" / f"lib{name}-{pin}.rlib"),
        ]
    compile_rust(extra + [str(root), "-o", "libhalo2_mobile.rlib"])
    args += ["--cfg", "mobile_key", "--extern", "halo2_proofs=libhalo2_mobile.rlib"]
compile_rust(["--crate-name", "halo2_poseidon", "--crate-type", "rlib", str(src)])
exe = work / "native.exe"
source = Path("native.rs").resolve()
if account:
    assert "--bridge" not in sys.argv
    exe = work / "account.exe"
    args.extend(["-A", "dead_code", "-A", "unused_imports"])
    code = source.read_text()
    # Reuse the exact field, range, EC, Poseidon and profiler code without
    # compiling the note circuit, recovery wire, or HPKE.
    core = code[: code.index("#[derive(Clone)]\nstruct Ticket")]
    for first, last in [
        ("fn hash<const", "fn key("),
        ("fn scalar(", "fn recover("),
        ('#[cfg(target_os = "android")]\nstruct Peak', "fn main()"),
    ]:
        core += code[code.index(first) : code.index(last, code.index(first))]
    source = work / "account.rs"
    base = Path("account.rs").read_text()
    if cycle:
        if android:
            args.extend(
                [
                    "-L",
                    "native=D:/aouca38e4-android/qualification/aoem-crypto-android-arm64-0.1.0/jni/arm64-v8a",
                ]
            )
        pin = "761089d6488a3ce8" if android else "2b813714130e36b5"
        args.extend(
            [
                "--extern",
                "num_bigint="
                + str(deps / "num-bigint" / pin / "out" / f"libnum_bigint-{pin}.rlib"),
            ]
        )
        import os
        projection = (
            Path(os.environ["AOEM_MOBILE_SRC"])
            / "crates/optional/zkvm-executor/src/halo2_backend/projection.rs"
        )
        shutil.copyfile(projection, work / "projection.rs")
        shutil.copyfile(projection.with_name("poseidon_rows.rs"), work / "poseidon_rows.rs")
        shutil.copyfile("linked.rs", work / "linked.rs")
        exe = work / "cycle.exe"
        if "--private-append" in sys.argv:
            if any(x in sys.argv for x in ("--wallet-jni", "--hidden-debit")):
                raise ValueError("private append uses a distinct unsigned proof ABI")
            args.extend(["--cfg", "private_append"])
            shutil.copyfile("private_append.rs", work / "private_append.rs")
            exe = work / "cycle_append.exe"
        if "--hidden-debit" in sys.argv:
            if "--wallet-jni" in sys.argv:
                raise ValueError("hidden debit is unsigned and must not enter the v4 JNI ABI")
            args.extend(["--cfg", "hidden_debit"])
            exe = work / "cycle_hidden.exe"
        if "--mobile-vk" in sys.argv:
            assert android
            import build_mobile_vk

            build_mobile_vk.build(work, args)
            shutil.copyfile("mobile_vk.rs", work / "mobile_vk.rs")
            if "--private-append" not in sys.argv:
                exe = work / ("cycle_hidden.exe" if "--hidden-debit" in sys.argv else "cycle_vk.exe")
        source = work / "cycle_main.rs"
        shutil.copyfile("checkpoint.rs", work / "checkpoint.rs")
        shutil.copyfile("cycle.rs", work / "cycle.rs")
        base = base[: base.index("fn main()")] + "mod cycle; fn main(){cycle::run()}"
    source.write_bytes((core + base).encode())
elif "--bridge" in sys.argv:
    exe = work / "bound.exe"
    args.extend(["--cfg", "bridge", "-A", "dead_code", "-A", "unused_imports"])
    for name in [
        "sha256.rs",
        "sha256/compact.rs",
        "sha256/word_rows.rs",
        "private_value.rs",
        "mldsa65_signature.rs",
    ]:
        (work / name).parent.mkdir(exist_ok=True)
        shutil.copyfile(work.parent / "delivery-compare" / name, work / name)
    for name in ["native.rs", "bridge.rs"]:
        shutil.copyfile(name, work / name)
    source = work / "native.rs"
if "--wallet-jni" in sys.argv:
    if not (
        cycle and android and "--mobile-key" in sys.argv and "--pkl110" in sys.argv
    ):
        raise ValueError("Wallet JNI requires PKL110 mobile key build")
    wallet = Path("../../../sdk/mobile/packages/wallet/android").resolve()
    shutil.copyfile(wallet / "linked_jni.rs", work / "linked_jni.rs")
    obj = work / "linked_jni.o"
    subprocess.run(
        [str(linker), "-fPIC", "-O3", "-c", wallet / "linked_jni.c", "-o", obj],
        check=True,
    )
    args.extend(
        [
            "--cfg",
            "wallet_jni",
            "--crate-type",
            "cdylib",
            "-C",
            f"link-arg={obj}",
            "-C",
            "link-arg=-Wl,-z,max-page-size=16384",
        ]
    )
    exe = work / "libnov_wallet_linked.so"
compile_rust(
    [
        "--extern",
        "halo2_poseidon=libhalo2_poseidon.rlib",
        str(source),
        "-o",
        str(exe),
    ]
)
print(exe, hashlib.sha256(exe.read_bytes()).hexdigest())
