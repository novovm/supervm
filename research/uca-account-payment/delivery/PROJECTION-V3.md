# Linked account projection v3, 2026-12-18

AOEM 9bfdd6f76e7fd0b023917919dadfc895604c4e8d. Qualification only.

Each change carries its expected slot value. AOEM validates the entire batch
against the expected projection root before changing any leaf and reduces
shared ancestors once. A private path has 32 siblings and 32 private bits.
The wallet never hashes the full roster. This profile supports 2^32 slots,
not arbitrary truncation of UCA IDs. Slot allocation is not implemented.
The old four-bit cycle benchmark cannot provide a linked payment witness.

The leaf binds the account opening (including control secret, grant, initial
funding, cumulative debit and version) to the hash of the payer modulus and
encrypted cumulative income. A single Halo2 proof binds the path, state
transition, fee and serial to the linked Paillier responses. Four Poseidon
partial rounds share one row, preserving all nonlinear checks. At k=11 this
used 1831 rows. The same domain, control secret and debit version yield the
same serial across income changes. Verifiers must separately check Paillier
equality, signature authorization, canonical parent and global serial absence.

The SDK checks signed routes and reads the NVPD0003 projection under the
same installed certified head as the payer income. The anchor commits to
chain, genesis, economic pin, height, block, native root and projection.
It enters the linked challenge. Missing entries are errors. No production
projection publisher or authorized linked spend handler is installed.

## Reproduction with the existing Windows qualification caches

Set AOEM_MOBILE_SRC to the AOEM checkout above. Follow MOBILE-PK.md for
toolchain setup. From this directory in PowerShell run

    python build_income.py $env:AOEM_MOBILE_SRC
    python build_native.py --cycle
    python build_native.py --cycle --android --linked-opt --mobile-vk --arm-fast --mobile-key --pkl110
    python export_mobile_pk.py
    python -u linked_pay.py --android --mobile-vk --stage-pair --dense-runs 5

For JNI add --wallet-jni to the Android build and follow WALLET-JNI.md.
The dense pack retains the v2 storage layout with a new digest.
All hashes below are SHA-256.

    pack e4a3c4fbfad1eaa4df852d5e557dd47d9435fe05b327b7fb55702c425b421ae4
    JNI  552635ccb6d52301b5963e937938a1a4ac36dd2132940b99290a73428db8afb0
    AAR  2b4f9ce49c53034fa366bddf1ccb8bb6020f0320f78b96e75062dc4d52c2a6d2
    CLI  41362e4a8486bf6a9e82908ee52e7c48301d6494e127eedf0a6170f3465b84d2

## Results

Each PKL110 CLI process uses a fresh prover followed by a second call.
Microseconds from prove_inner through ML-DSA-65 signature include dense pack
loading on cold runs. They exclude process creation, obtaining the witness,
protected key access, app lifecycle, network and consensus. The same test
payment uses 20 + 29 NOV income, 1 NOV transfer and 0.001 NOV fee.

    cold      warm    cold Halo2    cold parallel ready    peak KiB
    957841    959431     651005           299583              53456
    964244    972849     653960           306719              53408
    953665    975815     648448           301534              52952
    967822    972693     661670           300673              53404
    956504    971291     656020           292144              53348

Ten 13379-byte signed frames independently verified on Windows. Test keys
only. The driver regenerated the post-projection with AOEM from each
verified debit and both ciphertexts. The native harness staged the directory
replacement, two credits and serial in one update from the same input root.
Restoring its witness after dropping the in-memory store confirmed the
updated root, credits and replay rejection. Each run used the same initial
state independently. This is neither a disk restart nor consensus finality.
Header metadata is a fixture. No live chain or customer funds were used.
Separate desktop rerun also changed income to 50 NOV and verified the same
serial with a new proof and rejection under the previous pin.
The earlier JNI run exercised six unsigned proofs, six corrupted proofs
rejected, 983991 to 1028247 us including JNI. The new combined staging
test was run with CLI. Wallet native-client built and 10 library tests passed.

Remaining gates include persistent AOEM projection maintenance at registration,
rotation and settlement, private path distribution, protected authorization,
unlinkable routing (public moduli remain linkable), independent validation
of the projected update and a finalized transaction with reboot and re-spend.
No application latency or 500 ms result is claimed.
