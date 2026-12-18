"""Compile AOEM Pasta shader components for a shaderInt64-free Android device."""
from pathlib import Path
from subprocess import run
import struct
import hashlib


def build(work, args):
    src = Path(
        "D:/WEB3_AI/AOEM/crates/backend/aoem-backend-gpu/aoem-gpu-device/src/pasta_shaders"
    )
    ndk = Path("D:/Android/Sdk/ndk/28.2.13676358")
    tools = ndk / "shader-tools/windows-x86_64"

    def read(name):
        s = (src / name).read_text()
        digest = hashlib.sha256(s.encode()).hexdigest()
        expected = {
            "vesta_msm.comp": "345f0ba8fc00f491ecabb938f4ad9500234a0c554752d88920c1f56d4c6b1f98",
            "pasta_fft.comp": "b02a2c974b2b721f6333ec304e0522aa8675bbc6cd5b6583dd934a19b9bf4d36",
            "pasta_fp_arithmetic.glsl": "cf51c9c1c04d2ecbeea464666ce29609eecb625195d4b6dc0fa2d942fa1576ec",
        }
        if digest != expected[name]:
            raise ValueError(f"Requalify changed AOEM kernel {name}")
        print(name, digest)
        return s

    msm = read("vesta_msm.comp")
    fft = read("pasta_fft.comp")
    fp = read("pasta_fp_arithmetic.glsl")
    arith = msm[msm.index("uint subtract_word") : msm.index("bool is_zero")]
    fft = fft[fft.index("layout(local_size_x") :]
    fft = "#version 450\n" + fft.replace(
        '#include "pasta_fp_arithmetic.glsl"',
        fp[: fp.index("Fp reduce")] + arith.replace("Fq", "Fp").replace("_fq", "_fp"),
    ).replace("set=0,binding=2,std140", "push_constant")
    msm = (
        msm[: msm.index("// Same four-word")]
        + """
layout(set=0,binding=2,std430) writeonly buffer Sums {Jacobian sums[];};
layout(push_constant) uniform Dispatch {uint n; uint buckets; uint unused;};
"""
        + msm[msm.index("const uint P[") : msm.index("void reduce_lanes")]
        + """
void main(){
 uint i=gl_GlobalInvocationID.x;
 if(i>=buckets)return;
 Jacobian acc=IDENTITY;
 for(uint j=indices[i];j<indices[i+1u];++j)
   acc=mixed(acc,bases[indices[j]]);
 sums[i]=Jacobian(mul_fq(acc.x,CANONICAL_ONE),mul_fq(acc.y,CANONICAL_ONE),mul_fq(acc.z,CANONICAL_ONE));
}
"""
    )
    # Runtime limb count prevents Mali from expanding every nested
    # multiplication loop at pipeline creation. Always eight, set by host.
    msm = msm.replace("uint unused;", "uint limbs;")
    start = msm.index("Fq mul_fq")
    end = msm.index("bool is_zero")
    msm = msm[:start] + msm[start:end].replace("< 8u;", "< limbs;") + msm[end:]
    with (work / "kernels.h").open("w") as f:
        for name, s in [("fft", fft), ("msm", msm)]:
            path = work / (name + ".comp")
            path.write_text(s)
            out = path.with_suffix(".spv")
            run([tools / "glslc.exe", "-O", path, "-o", out], check=True)
            run([tools / "spirv-val.exe", out], check=True)
            data = out.read_bytes()
            print(name, len(data), hashlib.sha256(data).hexdigest())
            f.write(
                "static const unsigned int "
                + name
                + "[]={"
                + ",".join(hex(x[0]) for x in struct.iter_unpack("<I", data))
                + "};\n"
            )
    cc = (
        ndk
        / "toolchains/llvm/prebuilt/windows-x86_64/bin/aarch64-linux-android26-clang.cmd"
    )
    import sys
    import os

    extra = []
    if "--arm-fast" in sys.argv:
        rel = "crates/optional/zkvm-executor/src/halo2_backend/arm64_msm.rs"
        if "AOEM_MOBILE_SRC" in os.environ:
            source = (Path(os.environ["AOEM_MOBILE_SRC"]) / rel).read_text().encode()
        else:
            # A local checkout may have unrelated work. Read the pinned main
            # object without changing its branch, index or files.
            source = run(
                [
                    "git",
                    "-C",
                    "D:/WEB3_AI/AOEM",
                    "show",
                    f"f0ad77c0cc9946d5f0f628ac49c07efbc27734e0:{rel}",
                ],
                check=True,
                capture_output=True,
            ).stdout.replace(b"\r\n", b"\n")
        if (
            hashlib.sha256(source).hexdigest()
            != "b7bbe95dd6e825042905b01cde269e51fa7e6b5c2fbb9cc7b04eec2f9511266a"
        ):
            raise RuntimeError("unexpected AOEM ARM64 MSM source")
        (work / "arm64_msm.rs").write_bytes(source)
        args.extend(
            [
                "--extern",
                "rayon=D:/nov-b2-minimal-target-android/aarch64-linux-android/release/build/rayon/342007112ec59fd1/out/librayon-342007112ec59fd1.rlib",
            ]
        )
        # Same pinned crate as the local Android build cache, with ARM64 assembly.
        registry = Path.home() / ".cargo/registry"
        crate = next((registry / "cache").glob("*/aws-lc-sys-0.47.0.crate"))
        if (
            hashlib.sha256(crate.read_bytes()).hexdigest()
            != "8bfbe32ac36b3c428696ce315464181bc4029d689fd58e3f2a4e58c252242f52"
        ):
            raise RuntimeError("unexpected AWS-LC crate")
        lc = registry / "src" / crate.parent.name / crate.stem / "aws-lc"
        build = work / "lc"
        cmake = ndk.parents[1] / "cmake/3.22.1/bin/cmake.exe"
        run(
            [
                cmake,
                "-S",
                lc,
                "-B",
                build,
                "-G",
                "Ninja",
                f"-DCMAKE_MAKE_PROGRAM={cmake.with_name('ninja.exe')}",
                f"-DCMAKE_TOOLCHAIN_FILE={ndk}/build/cmake/android.toolchain.cmake",
                "-DANDROID_ABI=arm64-v8a",
                "-DANDROID_PLATFORM=android-26",
                "-DCMAKE_BUILD_TYPE=Release",
                "-DDISABLE_GO=ON",
                "-DDISABLE_PERL=ON",
                "-DBUILD_TESTING=OFF",
                "-DBUILD_TOOL=OFF",
                "-DBUILD_SHARED_LIBS=OFF",
                "-DCMAKE_POSITION_INDEPENDENT_CODE=ON",
            ],
            check=True,
        )
        run([cmake, "--build", build, "--target", "crypto"], check=True)
        extra = [
            "-I",
            lc / "include",
            "arm_modpow.c",
            build / "crypto/libcrypto.a",
            "-Wl,--exclude-libs,ALL",
        ]
        args.extend(
            [
                "--cfg",
                "arm_fast",
                "-C",
                "target-feature=+aes,+sha2,+lse",
                "-C",
                "codegen-units=8",
            ]
        )
    out = work / "libnov_pasta_vk.so"
    run(
        [
            cc,
            "-Wall",
            "-Werror",
            "-O3",
            "-shared",
            "-fPIC",
            "-I",
            work,
            "mobile_vk.c",
            *extra,
            "-lvulkan",
            "-o",
            out,
        ],
        check=True,
    )
    args.extend(["--cfg", "mobile_vk", "-L", "native=" + str(work)])
    print(out, hashlib.sha256(out.read_bytes()).hexdigest())
