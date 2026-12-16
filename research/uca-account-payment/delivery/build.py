"""Windows qualification build from pinned AOEM, reusing the k15 rustc cache."""
from pathlib import Path
import subprocess
import hashlib
import argparse

parser = argparse.ArgumentParser()
parser.add_argument('--compare', action='store_true')
parser.add_argument('--fixed-context', action='store_true')
parser.add_argument('--exporter', action='store_true')
options = parser.parse_args()
if options.exporter and (not options.compare or options.fixed_context):
    parser.error("use --compare --exporter without --fixed-context")
compare = options.compare
fixed = options.fixed_context
if fixed and not compare:
    parser.error("fixed context is a comparison profile only")

root = Path(__file__).resolve().parent
aoem = Path("D:/WEB3_AI/AOEM")
base = aoem / "target-c-hpke-kdf-test"
deps = Path("D:/nov-b2-minimal-target/release/build")
work = base / ("delivery-fixed" if fixed else "delivery-compare" if compare else "delivery-cached")
if options.exporter:
    work = base / "delivery-exporter"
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
    if options.exporter:
        from exporter_circuit import adapt
        text = adapt(name, text, swap)
    path = work / (name + ".rs")
    path.parent.mkdir(exist_ok=True)
    path.write_bytes(text.encode())


for name in ("sha256", "sha256/word_rows", "sha256/compact", "hpke_x25519",
             "hpke_kdf", "hpke_poly1305"):
    source = src(name)
    if fixed and name == "hpke_kdf":
        # Both extract inputs are profile constants. No witness, DH or key
        # material contributes to these digests. Bind them in the fixed columns.
        import hmac
        suite = b"HPKE-v1HPKE\x00\x20\x00\x01\x00\x03"
        info = b"novovm.nov.private-note-recovery.v1\0"
        hashes = b"".join(hmac.digest(b"", suite + part, "sha256")
                          for part in (b"psk_id_hash", b"info_hash" + info))
        begin = source.index("    for (label, suffix) in [")
        end = source.index("    let message = SUITE\n        .iter()", begin)
        source = source[:begin] + (
            '    if info != b"novovm.nov.private-note-recovery.v1\\0" { return Err(Error::Synthesis); }\n'
            f'    const FIXED_HASHES: [u8; 64] = {list(hashes)};\n'
            '    context.extend(FIXED_HASHES.map(|b| sha.fixed_byte(b)));\n'
        ) + source[end:]
    put(name, source)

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
if compare:
    # Generate the joint circuit instances from precisely the single-note
    # constructor and the same pinned PK initializer.
    constructor = circuit[circuit.index("        let inputs = instances(public)?;"):
                          circuit.index("        let pk = self.0.pk")]
    key = circuit[circuit.index("        let pk = self.0.pk"):
                  circuit.index("        let mut t = Blake2bWrite")]
    joint = (root / "joint.rs").read_text(encoding="utf8")
    joint = swap(joint, "        // SINGLE_CONSTRUCTOR", constructor)
    circuit += "\n" + swap(joint, "        // PINNED_KEY", key)
    put("compare", (root / "compare.rs").read_text(encoding="utf8"))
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
driver = (root / "driver.rs").read_text(encoding="utf8")
if compare:
    driver = swap(driver, "mod hpke_chacha;", "mod compare;\nmod hpke_chacha;")
    driver = swap(driver, "    let width = match", """    if mode.starts_with("bench-") {
        return compare::run(&mode);
    }
    let width = match""")
put("h3_delivery", driver)
args = ["--edition=2021", "-C", "opt-level=2"]
for lib, pin in (("halo2_proofs", "379d111dc2ec36e5"), ("hex", "97b7c0e7bd051a41"),
                 ("rand_core", "c17440cfc40d743a")):
    args.extend(["--extern", lib + "=" + str(deps / lib / pin / "out" / f"lib{lib}-{pin}.rlib")])
for directory in deps.glob("*/*/out"):
    args.extend(["-L", "dependency=" + str(directory)])
for name in ("sha2", "zeroize"):
    args.extend(["--extern", name + "=" + str(sorted((deps / name).glob("*/out/*.rlib"))[0])])
exe = base / ("h3_delivery_fixed.exe" if fixed else "h3_delivery_compare.exe" if compare else "h3_delivery_cached.exe")
if options.exporter:
    exe = base / "h3_delivery_exporter.exe"
args.extend(["h3_delivery.rs", "-o", str(exe)])
(work / "build.args").write_bytes("\n".join(args).encode())
subprocess.run(["rustc", "@build.args"], cwd=work, check=True)
print(exe, hashlib.sha256(exe.read_bytes()).hexdigest().upper())
