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
as produced by the packager. The technical director UCA 3012600 signs both
manifests, both node binaries, both AOEM cores and the rule transition in
one ML-DSA-65 message. Its H26 primary key reference is fixed in the protocol.
No separate publisher identity, validator key or package-supplied public key
can authorize an upgrade.

## Prepare for the owner

Use Python 3.11 or later from a trusted checkout. Run the original
`novovmctl native-business-activation` with `prepare-private-payment` against
the authenticated chain and installed economic policy. Save its successful
JSON output as `PREPARE_JSON`. Check the versions, fee policy and profile.

```text
python scripts/novovm-verify-release.py --prepare-director PREPARE_JSON --novovm-commit NOVOVM_SHA --aoem-commit AOEM_SHA --windows WINDOWS_DIR --linux LINUX_DIR
```

This read-only command returns `verified=false` and `status=unsigned_review`
on a successful inspection. It cannot authorize installation or register a
package for retention. Check the two lock digests against the original Git
blobs. Compare the displayed upgrade digest with the one in the owner's
protected signer. A change of any pinned byte requires a fresh review.

1. Supply the `upgrade_review` object alongside the normal network and runtime
   pins to the existing `novovm-uca-signer` in the original director's
   AppContainer. The owner checks the displayed values and confirms once.
2. Distribute the successful response's `data` object as a separate public
   `DirectorRelease` alongside the unchanged packages. Keep the key on the
   original device. Never put the signature inside a signed manifest.

## Verify before installation

Verify with a trusted, already installed AOEM library and an independently
authenticated SHA-256 pin for that library. Keep the verifier, this library
and its dependencies outside the extracted packages. Use a local directory
under your control. Keep its contents unchanged until installation.

```text
python scripts/novovm-verify-release.py --director-release RELEASE_JSON --trusted-aoem LOCAL_AOEM --trusted-aoem-sha256 TRUSTED_SHA --novovm-commit NOVOVM_SHA --aoem-commit AOEM_SHA --windows WINDOWS_DIR --linux LINUX_DIR
```

Require success and `verified=true` with `status=director_verified`. Release
acceptance checks both platforms. A recipient may omit the other platform's
directory when checking a single installation. The signature always covers
both sets of pins. The verifier checks the original manifest bytes, exact
file list, individual hashes, checksums, FULLMAX inventory, clean source,
runtime paths, AOEM provenance and the pair's lock digests. Pass the verified
platform's `release_manifest_sha256` to the existing installer. The node
recomputes its own rules and verifies the issuer independently.

## Network activation

1. On the exact staged platform, provide `--director-release FILE`,
   `--node-binary FILE` and `--release-manifest FILE` alongside the
   original validated AOEM and chain inputs, before the
   `approve-private-payment` or `assemble-private-payment` subcommand.
   The existing commands can derive the changing subject without a manual
   `--subject-sha256` when verifying an issued release. A supplied pin must
   still match. Every acknowledgement covers the release digest and the
   exact certified parent. Discard stale acknowledgements when the parent
   moves. Reuse the owner's signature only for the identical transition
   and artifacts.
2. Run `review-existing` on a detached database with the assembled
   certificate and the locally computed subject digest. Check the runtime
   and image against the release before coordinated cutover. Each updated
   resident node additionally checks its own executable and AOEM pin.
   The wallet checks the issuer and the weighted consensus certificate
   against its certified chain. Upgrade signing is outside the payment path.

The commands do not distribute files, change running services or schedule
a fleet rollout. The existing deployment owner performs that work. An
installed older binary cannot enforce the new issuer policy until updated.
