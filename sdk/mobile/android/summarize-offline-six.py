"""Review completed offline-six-qa logs and C verifier outputs. No wallet access."""
import hashlib
import re
import sys
from pathlib import Path
from statistics import median


def require(ok, label):
    if not ok:
        raise ValueError(label)


def fields(line):
    return {k: int(v) for k, v in re.findall(r"\b(\w+)=(\d+)\b", line)}


def review(root):
    lines = (root / "phoneB.log").read_text().splitlines()
    require(lines[-1] == "offline_only=1 complete=1", "incomplete run")
    init = fields(lines[0])["init_us"]
    require(len(lines) == 24, "expected cold and ten hot rounds")
    results = []
    for i in range(11):
        a, b = map(fields, lines[1 + 2*i:3 + 2*i])
        require(a["round"] == b["round"] == i and a["m21"] == int(i > 0)
                and a["m5"] > 0 and b["verify_call_us"] > 0, "invalid timings")
        folder = root / f"pkl-{i}"
        log = (folder / "packet.log").read_text()
        packet = (folder / "offline-only.nvnpay").read_bytes()
        proof = (folder / "six.proof").read_bytes()
        require("offline_only=true authenticated_ledger=false asset_admission=false outputs=3" in log
                and "rejected=8 " in log and len(packet) == 34708 and len(proof) == 28640
                and proof in packet and "sha256=" + hashlib.sha256(packet).hexdigest() in log,
                f"packet {i}")
        verify = (folder / ("recheck.log" if i == 0 else "verify.log")).read_text()
        require("rejected=suite,transaction,root,nullifier,output0,output1,output2,fee,params,proof,truncation,five-slot-profile" in verify, "negative checks")
        results.append(dict(pure=a["m5"], prepare=sum(a[f"m{j}"] for j in range(4)),
                            through_save=a["call_us"] + b["save_us"] + (init if not i else 0),
                            mobile_verify=b["verify_call_us"], desktop_verify=fields(verify)["verify_us"],
                            msm=a["m7"], permutation=a["m8"], quotient=a["m10"], ipa=a["m11"]))
    samples = (root / "memB.log").read_text().splitlines()
    require(all(s.startswith("sample ") and len(s.split()) == 7 for s in samples), "guard")
    _, ins, outs, avail, peak, swap = zip(*(map(int, s.split()[1:]) for s in samples))
    require(min(ins + outs) >= 0 and max(x+y for x, y in zip(ins, outs)) < 8192
            and min(avail) >= 576716 and max(peak) < 576716, "memory")
    print("offline only / microseconds   cold   hot_median   hot_min   hot_max")
    for name, cold in results[0].items():
        hot = [r[name] for r in results[1:]]
        print(name, cold, median(hot), min(hot), max(hot))
    print("samples peak_KiB swap_KiB available_min_KiB pages_in pages_out",
          len(samples), max(peak), max(swap), min(avail), max(ins), max(outs))


if __name__ == "__main__":
    review(Path(sys.argv[1]))
