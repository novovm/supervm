"""Materialize a pair of offline-only vector tools from a pinned AOEM checkout."""
from pathlib import Path
import sys,subprocess,zipfile,io
base = '2bfc74f7ede3f658e00fa143ce7d24c716ec7a50'
dst=Path(sys.argv[1]).resolve()
dst.mkdir()
for name in ('control','packed'):
    root=dst/name
    tree = subprocess.check_output(['git','archive','--format=zip',base,'tools/aoem-six-vector','crates/optional/zkvm-executor','third_party/halo2_proofs','crates/ffi/aoem-ffi/src/nov_k13_profile.rs'])
    zipfile.ZipFile(io.BytesIO(tree)).extractall(root)
    h=root/'crates/optional/zkvm-executor/src/halo2_backend'
    if name=='packed':
        def patch(p,source,target):
            t=p.read_bytes()
            if t.count(source) != 1:
                raise ValueError(f'unexpected source: {p}')
            p.write_bytes(t.replace(source,target))
        for k in (7,8):
            patch(h/'nov_b2_payment.rs',f'if PROBE_SLOTS >= {k} {{'.encode(),f'if PROBE_SLOTS == 6 || PROBE_SLOTS >= {k} {{'.encode())
        q=h/'nov_b2_payment/public_policy_qualification.rs'
        patch(q,b'WALLET-UCA32-RESEARCH-SIX-V1',b'OFFLINE-PACKED-SIX-ONLY-V1')
        patch(q,b'fn proof_bytes<const S: usize>() -> usize {',b'fn proof_bytes<const S: usize>() -> usize {\n    if S == 6 { return 29_408; }')
