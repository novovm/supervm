"""QA14 static diagnostic. Does not load the library or establish readiness."""
import argparse
import hashlib
import subprocess
from pathlib import Path


def audit(lib, nm):
    raw = lib.read_bytes()
    if (raw[:6] != b"\x7fELF\x02\x01" or raw[16:20] != b"\x03\0\xb7\0"):
        raise ValueError("expected Android ARM64 shared object")
    output = subprocess.check_output([nm, "-D", "--defined-only", lib], text=True)
    names = {s.split()[-1] for s in output.splitlines() if s.strip() and s.split()[-1].startswith("Java_")}
    prefix = "Java_org_novochat_novochat_NativeDeliveryTask_"
    required = {prefix + suffix for suffix in (
        "nativeAutomaticPauseForIdentity", "nativeAutomaticRestoreV4",
        "nativeUcaRegistration", "nativeUcaRegistrationProof")}
    markers = ("optional_referral_elided", "matched_pinned_tip", "sources_merged",
               "matched_certified_tip", "recovery_timing", "probe_status")
    missing = sorted(required - names) + [s for s in markers if s.encode() not in raw]
    if missing:
        raise ValueError("incomplete recovery diagnostic, check tls-transport: " + ", ".join(missing))
    return hashlib.sha256(raw).hexdigest(), len(names)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("library", type=Path)
    parser.add_argument("llvm_nm", type=Path, help="trusted NDK llvm-nm executable")
    args = parser.parse_args()
    digest, count = audit(args.library.resolve(strict=True), args.llvm_nm.resolve(strict=True))
    print(f"sha256={digest} java_exports={count} static_only=true")
