# Verify a NOVOVM release

The Git source archive contains the source and build instructions. Obtain the
native runtime through the signed package for your platform. To assemble a
platform package, use a clean Git checkout and the verified AOEM FULLMAX
build for the pinned release commit.

Materialize both the SUPERVM and AOEM release sources without automatic
newline conversion. For a Git checkout, set repository-local
`core.autocrlf=false` before materializing the pinned tree. Check both
`Cargo.lock` files against the raw Git blobs for the pinned commits before
building or signing. Do not edit a packaged lock digest or share a freshly
generated lockfile across releases.

Build the official Windows and Linux base packages with the same `-ReleaseCommit`
and `-ReleaseAoemCommit`. Keep both `release-manifest.json` files byte-for-byte
as produced by the packager. The publisher signs each manifest with its
approved release signing key using OpenSSH's `novovm-release` namespace.

```sh
ssh-keygen -Y sign -f APPROVED_RELEASE_KEY -n novovm-release windows/release-manifest.json
ssh-keygen -Y sign -f APPROVED_RELEASE_KEY -n novovm-release linux/release-manifest.json
```

Distribute each signature alongside its archive, outside the package directory.
The recipient obtains the publisher's OpenSSH allowed signers file, principal,
and the two full source commits through the trusted release channel. An allowed
signers file supplied only by the downloaded package cannot establish trust.
An allowed signers entry can restrict the key to the `novovm-release` namespace.

Run the verifier with Python 3.11 or later and OpenSSH. Supply both platforms
for release acceptance. A recipient installing one platform can omit the other
platform's two arguments.

```text
python scripts/novovm-verify-release.py --allowed-signers ALLOWED_SIGNERS --signer PUBLISHER --novovm-commit NOVOVM_SHA --aoem-commit AOEM_SHA --windows WINDOWS_DIR --windows-signature WINDOWS_SIG --linux LINUX_DIR --linux-signature LINUX_SIG
```

The verifier authenticates the original manifest bytes, checks the signed file
set and every payload digest, and compares both Cargo lockfile hashes when
verifying the pair. For each platform it matches the nested AOEM inventory
against those payloads, checks the FULLMAX source commit, clean-build
declaration and lockfile hash, and verifies the runtime path and digest
against the SDK manifest. Pass the resulting `release_manifest_sha256` to the
existing installer for the corresponding platform. Verify from a local copy
whose contents are under your control and keep it unchanged until installation.
Release verification covers artifact identity and integrity. Runtime acceptance,
such as verification of the original chain with the packaged libraries, has
separate evidence.

## Owner-issued network upgrades from V17

The technical director's UCA 3012600 is the sole upgrade issuer on the
NOV network. Its primary ML-DSA-65 reference was certified at H26. The
protocol pins that reference independently of package metadata. OpenSSH
checks on build artifacts remain mandatory in this release process.

1. Use the existing `novovmctl native-business-activation` command with
   `prepare-private-payment` and the local authenticated chain inputs. Check
   the rule transition and fee policy. Save the JSON result. This step
   issues no authority to switch.
2. Use the two-platform verification command above with the extra argument
   `--activation-review PREPARE_JSON`. The resulting `upgrade_review` field
   contains the versions, canonical rules digest and both sets of manifest,
   node and AOEM hashes. Review the hashes against the original packages.
3. Supply only that field alongside the normal network and runtime pins to
   the protected `novovm-uca-signer` in the original director's AppContainer.
   The owner checks the displayed values and confirms once. Use the successful
   response's `data` object as the public director release. Never copy the
   director's key to a node. Never place the signature inside a manifest
   whose digest it covers.
4. On the exact staged platform, provide `--director-release FILE`,
   `--node-binary FILE` and `--release-manifest FILE` alongside the
   original validated AOEM and chain inputs, before the
   `approve-private-payment` or `assemble-private-payment` subcommand.
   The existing commands can derive the changing subject without a manual
   `--subject-sha256` when verifying an issued release. A supplied pin must
   still match. Every acknowledgement covers the release digest and the
   exact certified parent. Discard stale acknowledgements when the parent
   moves. Reuse the owner's signature only for the identical transition
   and artifacts.
5. Run `review-existing` on a detached database with the assembled
   certificate and the locally computed subject digest. Check the runtime
   and image against the release before coordinated cutover. Each updated
   resident node additionally checks its own executable and AOEM pin.
   The wallet checks the issuer and the weighted consensus certificate
   against its certified chain. Upgrade signing is outside the payment path.

The commands do not distribute files, change running services or schedule
a fleet rollout. The existing deployment owner performs that work. An
installed older binary cannot enforce the new issuer policy until updated.
