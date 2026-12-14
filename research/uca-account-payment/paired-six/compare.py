"""Run the two isolated Windows vector tools in balanced order, each in a fresh process."""
import ctypes as c
import hashlib
import json
from pathlib import Path
import re
from statistics import median
import subprocess
import sys

root, params, frame, out = map(lambda p: Path(p).resolve(), sys.argv[1:])
def digest(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()

if (digest(params) != "76ebe6b75b5281cb1dcc2eb04888968573758672b521522f62abedf6366bb876"
        or digest(frame) != "8dd41eb0f0f1772aed1c69522315b477fef28da0803f7eaff41f4ea2002557f5"):
    raise ValueError("expected pinned offline inputs only")
out.mkdir()
names = ["control", "packed"]
def call(name, mode, *args, reject=False):
    with subprocess.Popen([root/(name+".exe"), mode, params, *args], stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, text=True) as proc:
        text = proc.communicate(timeout=120)[0]
        counters = (c.c_size_t * 9)()
        if not c.windll.psapi.GetProcessMemoryInfo(c.c_void_p(int(proc._handle)), c.byref(counters), c.sizeof(counters)):
            raise c.WinError()
        if reject:
            if proc.returncode == 0 or text.strip() != "Error: incorrect k=13 proof width":
                raise RuntimeError("cross-profile acceptance")
            return text
        if proc.returncode:
            raise RuntimeError(text)
        return text, counters[1]

rows = []
for i in range(11):
    for name in names[::1 if i%2==0 else -1]:
        stem = out / f"{i}-{name}"
        header, proof = stem.with_suffix(".header"), stem.with_suffix(".proof")
        log, peak = call(name,"prove-test-vector",frame,proof,header)
        ver, _ = call(name,"verify",header,proof)
        if (header.read_bytes()!=frame.read_bytes()[:547] or
                proof.stat().st_size != dict(control=28640,packed=29408)[name] or
                "rejected=suite,transaction,root,nullifier,output0,output1,output2,fee,params,proof,truncation,five-slot-profile" not in ver):
            raise ValueError("vector or negative check mismatch")
        if i==0:
            stem.with_suffix(".reject").write_text(call(names[1-names.index(name)],"verify",header,proof,reject=True))
        stem.with_suffix(".log").write_text(log+ver)
        row = dict(re.findall(r"(\w+)=(\d+)",log+ver))
        rows.append(dict(round=i,variant=name,sha=digest(proof),peak_bytes=peak,**{k:int(v) for k,v in row.items()}))
        print(i,name,row["offline_cpu_prove_us"],peak,flush=True)

if len({row['sha'] for row in rows}) != len(rows):
    raise ValueError("unexpected repeated proof")
summary = {"exe":{n:digest(root/(n+".exe")) for n in names},"frame":digest(frame),"params":digest(params)}
for k in ["offline_cpu_prepare_us","offline_cpu_prove_us","offline_export_us","verify_us","peak_bytes","proof_bytes"]:
    a,b=([row[k] for row in rows if row["round"] and row["variant"]==n] for n in names)
    summary[k] = [median(a),median(b),median([y-x for x,y in zip(a,b)]),sum(y<x for x,y in zip(a,b))]
(out/"rows.json").write_text(json.dumps(rows,indent=2))
(out/"summary.json").write_text(json.dumps(summary,indent=2))
print(summary)
