"""Windows qualification build from pinned AOEM, reusing the k15 rustc cache."""
from pathlib import Path
import subprocess
import hashlib

root = Path(__file__).resolve().parent
aoem = Path("D:/WEB3_AI/AOEM")
base = aoem / "target-c-hpke-kdf-test"
deps = Path("D:/nov-b2-minimal-target/release/build")
work = base / "delivery-cached"
work.mkdir(exist_ok=True)
rev = "286d6ea1aa0bc528cc12a16cf20633cb17b5fba8"


def src(name):
    path = "crates/optional/zkvm-executor/src/halo2_backend/" + name + ".rs"
    return subprocess.check_output(["git", "-C", aoem, "show", rev + ":" + path]).decode()


def swap(text, old, new):
    if text.count(old) != 1:
        raise ValueError(old)
    return text.replace(old, new)


def put(name, text):
    path = work / (name + ".rs")
    path.parent.mkdir(exist_ok=True)
    path.write_bytes(text.encode())


for name in ("sha256", "sha256/word_rows", "sha256/compact", "hpke_x25519",
             "hpke_kdf", "hpke_poly1305"):
    put(name, src(name))

chacha = swap(src("hpke_chacha"), "let mut out = Vec::with_capacity(13);",
              r'''let claim = hash(b"NOV/payment-view/v1\0", &[&claim, blind])?;
    let mut out = Vec::with_capacity(9);''')
put("hpke_chacha", swap(chacha, "        epoch,\n        amount,\n        &owner,\n", ""))

circuit = src("hpke_recovery").replace("[u128; 13]", "[u128; 9]").replace("[Fp; 13]", "[Fp; 9]")
circuit = swap(circuit, """        || public[3] == 0
        || public[3] > u64::MAX as u128
        || public[4] == 0
""", "")
circuit = swap(circuit, "secret: &[u8; 241]", "epoch: u64, secret: &[u8; 241]")
circuit = swap(circuit, "(public[3] as u64).to_be_bytes()", "epoch.to_be_bytes()")
# A verifier constructs the VK only. On the proving path reuse the PK
# for exactly the same pinned circuit and IPA parameters, never the witness.
circuit = swap(circuit, "    vk: plonk::VerifyingKey<EqAffine>,",
               """    vk: plonk::VerifyingKey<EqAffine>,
    pk: OnceLock<Result<plonk::ProvingKey<EqAffine>, ()>>,""")
circuit = swap(circuit, "Ok(Context { params, vk })",
               "Ok(Context { params, vk, pk: OnceLock::new() })")
circuit = swap(circuit, "let pk = plonk::keygen_pk(&self.0.params, self.0.vk.clone(), &empty())?;",
               """let pk = self.0.pk.get_or_init(|| {
            let start = std::time::Instant::now();
            let key = plonk::keygen_pk(&self.0.params, self.0.vk.clone(), &empty()).map_err(|_| ())?;
            eprintln!("delivery keygen_pk_us={}", start.elapsed().as_micros());
            Ok(key)
        }).as_ref().map_err(|_| Error::Synthesis)?;""")
circuit = swap(circuit, "            &pk,", "            pk,")
circuit = swap(circuit, "        drop(pk);\n", "")
put("hpke_recovery", circuit)

# Keep only the shared SHA config and exact private-note preimage helpers.
signature = src("mldsa65_signature")
private = src("private_value")
put("mldsa65_signature", """use super::sha256::Bit;
use halo2_proofs::{arithmetic::Field, pasta::Fp,plonk::*,circuit::{Region, Value},poly::Rotation};
#[derive(Clone, Debug)]
""" + signature[signature.index("pub(super) struct ResponseNormConfig"):signature.index("fn decode_signature(")])
put("private_value", """use super::sha256::{Bit,Sha256Region};
use halo2_proofs::{circuit::Value,plonk::Error};
type Byte=[Bit;8];
""" + next(x for x in private.splitlines() if x.startswith("const OWNER_DOMAIN:")) + "\n"
    + private[private.index("pub(super) fn owner_reference("):private.index("/// Authenticate the payer's input note")]
    + private[private.index("pub(super) fn assign_bytes<"):private.index("pub(super) fn assign_note(")])
put("h3_delivery", (root / "driver.rs").read_text(encoding="utf8"))
args = ["--edition=2021", "-C", "opt-level=2"]
for lib, pin in (("halo2_proofs", "379d111dc2ec36e5"), ("hex", "97b7c0e7bd051a41"),
                 ("rand_core", "c17440cfc40d743a")):
    args.extend(["--extern", lib + "=" + str(deps / lib / pin / "out" / f"lib{lib}-{pin}.rlib")])
for directory in deps.glob("*/*/out"):
    args.extend(["-L", "dependency=" + str(directory)])
for name in ("sha2", "zeroize"):
    args.extend(["--extern", name + "=" + str(sorted((deps / name).glob("*/out/*.rlib"))[0])])
exe = base / "h3_delivery_cached.exe"
args.extend(["h3_delivery.rs", "-o", str(exe)])
(work / "build.args").write_bytes("\n".join(args).encode())
subprocess.run(["rustc", "@build.args"], cwd=work, check=True)
print(exe, hashlib.sha256(exe.read_bytes()).hexdigest().upper())
