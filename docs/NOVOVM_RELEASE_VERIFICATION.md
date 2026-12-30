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

On Windows the release operator runs `scripts/windows/Request-NovovmDirectorRelease.ps1`
under the original non-elevated user after checking the director's registration
receipt and the SHA-256 of the unsigned review. Supply the installed launcher,
signer, runtime and dependency pins from the trusted installation, separately
from the candidate. Keep each release in its own private review directory.
The host uses the original 3012600 AppContainer and opens the signer's
interactive confirmation once. It accepts no approval flag. An existing
`DirectorRelease.json` goes directly to verification. A cancellation issues
nothing. Never distribute an unverified response or use a different release's
approval. There is no change to validator authority or startup in this step.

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

## Install and activate the signed V17 release on the existing chain

Use `scripts/novovm-upgrade.py` with Python 3.11 or later under the original
deployment supervisor. An older node has no downloader. The UCA deployment
owner must provision the trusted script, verifier, `scripts/novovm-v17.json`
and protected site settings once on each host. Neither the mirror nor the
node account may modify these tools, settings or application binaries.
The plan identifies the unchanged release archives. The chain's director
key authorizes the actual installed content.

### Local inputs

Keep the site JSON outside the release and Git. Use absolute paths and
lowercase SHA-256 hex. Do not copy one validator's site to a second machine.

- `source` is a direct HTTPS directory or absolute local mirror containing
  `DirectorRelease.json` and the named platform archive. Use normal TLS
  verification, no redirects or credentials in URLs.
- `root` is an existing private installation directory for this transition.
  Use a local filesystem with hard links. Grant the deployment account
  write access and the original service account read and execute access.
  Protect all ancestors, native dependencies and the supervisor environment.
- `trusted_aoem` and `trusted_aoem_sha256` identify the previously trusted
  independent local library. Never use a download as its own trust anchor.
- `node_config` and `node_config_sha256` identify the original V16 config.
  Keep its absolute storage, NOVONET and protected key paths unchanged.
  `progress` identifies the original resident progress report. `validator_id`
  is the local validator's authenticated 32-byte identifier in hex.
- `preceding_parent`, `anchor` and `profile` are the verified preceding
  parent JSON, finalized header proof and payment profile respectively.
  Each requires a companion field with the suffix `_sha256`. Refresh the
  first two from the authenticated chain if the head changes.
- For automatic confirmation set `outbox` to the original private,
  durable validator journal directory and `confirmation_mirror` to a
  separate public response spool. Use absolute paths. Provision the
  subdirectory named by the full `validator_id` under that spool. Grant
  this validator write access only to its own output directories. Preserve
  reservations across updates. Never share custody with the distributor.

### Deployment events

Run these actions from the trusted tool directory. Each failed command stops
that transition. Retain the original database, service and signing journals.
Never authorize a rollback, partial fleet restart or mixed-version run.

1. On an issued release event, invoke the following as the installer on each
   host. The script checks the director's signature before fetching the
   archive, validates all files, installs by release digest, binds the loader
   and derives the next subject from the local authenticated parent. Existing
   installations are reverified offline. Compare all four receipts.

   ```text
   python -IB novovm-upgrade.py prepare --site SITE
   ```

2. The deployment owner provisions a single fixed, on-demand task for
   each original validator under its own protected service identity.
   Use the exact `confirmation_job` returned by prepare in Windows Task
   Scheduler or append `.service` for a systemd oneshot. Use the existing
   protected runtime and environment, including the original credential
   binding. The fixed command is
   `python -IB novovm-upgrade.py acknowledge --site SITE`. Pin absolute
   interpreter, script and configuration paths under deployment control.
   Only the deployment owner may change these or start the job. Do not
   schedule the job for a directory server or a follower.

   Route the release-ready event to `prepare --site SITE --notify` after
   matching all four preparations and reconciling original journals. Plain
   prepare remains non-signing. A notification writes the reviewed subject
   to the protected installation and triggers the preconfigured job with
   no caller arguments. The job independently derives that subject, invokes
   the native validator signer once and exports only the public response.
   Repeated notifications for a completed operation export the identical
   bytes. A notification is not evidence of a vote. The native assembler
   checks signatures, release binding and weight.
   Never remove a reservation to retry an interrupted signer. Reconcile the
   original output first. The director does not sign again. Collect the
   original public responses for the same subject. Use the native weighted
   threshold and publish the resulting certificate under its exact subject.

   ```text
   python -IB novovm-upgrade.py assemble --site SITE --approval VOTE1 --approval VOTE2 --approval VOTE3 --certificate V17-SUBJECT.json
   ```

   For event-driven assembly the UCA coordinator uses a protected local
   `source` directory. Mirror only the public native confirmation from each
   validator's public response spool, unchanged, under
   `<source>/<validator_id>/<release>-<subject_sha256>.json`. Use full lowercase
   hex as returned by prepare or acknowledge. Never mirror reservations,
   credentials or the database. The complete Windows path may exceed 260
   characters. Use a long-path-aware copier. On each complete arrival run

   ```text
   python -IB novovm-upgrade.py assemble --site SITE --database-copy COPY
   ```

   This action never signs. It reads the exact current subject for the
   configured original validators, stages the public votes privately and
   lets the native CLI enforce signatures and weighted quorum. A separate
   native review must recover the same tip from the detached copy before
   atomic publication of `V17-<subject_sha256>.json`. A later notification
   rechecks that certificate without replacing it. A failed run leaves the
   old service running. Reconcile missing votes at their original outboxes.
   The assembler cannot select or restart the fleet.

3. On certificate availability, each host derives `SUBJECT` from its own
   tip and fetches only `V17-<subject_sha256>.json` from the configured source.
   A local certificate may instead be passed with `--certificate FILE`.
   The packaged CLI independently validates the schedule, signatures and
   recovery on an isolated copy of the database. The live database is
   forbidden as `COPY`. If the parent changes discard the obsolete subject
   and its votes. The same director release can cover the new subject if
   the binaries, manifests and rules remain identical.

   ```text
   python -IB novovm-upgrade.py qualify --site SITE --database-copy COPY
   ```

4. After all members qualify and the first payment is ready, the UCA
   coordinator drains the four processes at the same parent. The privileged
   pre-start hook below rechecks local state and detached recovery, then
   publishes `selected.json` atomically without overwriting another selection.
   The coordinator waits for all four successful selections before starting
   any new process. Keep the original identity, network restrictions,
   environment and stop mechanism. Start the foreground hook as the original
   service user. It verifies the local installation and opens only the
   existing chain, including on subsequent offline restarts.

   ```text
   python -IB novovm-upgrade.py switch --site SITE --database-copy COPY
   python -IB novovm-upgrade.py run --site SITE
   ```

The hooks do not install a scheduler, stop a peer or change service manager
configuration. A successful selection alone is insufficient to declare
activation. Require all four running image and core hashes, the certified
boundary, fresh peer authentication and matching finalized heads before
reporting the rollout. The wallet independently verifies the certificate
and actual payment receipts.

## Five-host V17 deployment

The deployment includes A, B, C, D and G. A through D have the original
validator role. B and G also serve discovery and follow the authenticated
chain. Include these services in the upgrade and in the restart receipts.
Keep one discovery endpoint available while the other is being updated.

Use the same signed Linux client, verifier and installer on G. Retain the
pinned discovery contacts, original transport identities, certified chain
cache, observer settings and state paths. Reverify the original local prefix
with the packaged client. Refuse an incomplete existing service profile.
Never initialize a fresh identity, assign a fifth vote or move validator
keys to a read service. Count a host as updated only after the running
process, identity, publication and latest authenticated head are confirmed.

### B and G read services

Use a dedicated read-service site with the same protected `root`, `source`,
`trusted_aoem` and `trusted_aoem_sha256` settings described above. Supply
`reader_profile` and `reader_profile_sha256` from the host's established
discovery profile. For discovery also include the live `bootstrap` and
`bootstrap_sha256`. Its `uca_state` must already reference that exact profile
and pin. Never substitute an old pre-registration file. The read-service
site needs no voting or management credentials.

For an existing profile missing the verified B direct address, the owner
may opt in with `directory_profile`, the absolute path to the public
[reviewed directory input](NOVONET_ASAS_ACODE_HANDOFF.md) pinned by
`directory_profile_sha256` in the release plan. This file supplies only
missing direct addresses. The chain, genesis, protocol, transport keys,
endpoint keys and relay lists must match. Local locators, explicit routes,
verification pins and identity stay in the original profile. Leave this
option unset for a relay-only policy. The frozen 5971b7cc deployment plan
pins the earlier B-only supplement. Keep the same plan bytes on all four
validators during activation.

For G, the [renewed contact review](NOVOVM_UCA_NATIVE_HANDOFF.md) covers
the original discovery identity on UDP 42054. The Windows reader verified
the following public source files from that review.

| File | SHA256 |
| --- | --- |
| `installed-discovery.json` | `8b8db72da0aadbbfbbe9e480d7ec007dda88dd40aa142c0d081fd7ac297d5854` |
| `bootstrap-1.json` | `5e4a55403d57f7f18286db499464f67032ff88da8e43e5f10208a21bbf83e9a2` |
| `bootstrap-2.json` | `5f0db885b4287a59ce974b6a3e8aa311b80fa1f5fed9e08e920338024590bafa` |

A reader already using the exact `5adfa924` input can stage those files
together in a separate protected directory. Compare the complete parsed
profile with the installed source. Only the empty direct list for the G
transport key may gain the single verified address. In a separate reader
site file pin this input as `reader_profile` and `reader_profile_sha256`.
Use the original state and the same signed package. On a different host
retain the host's own profile and verify that same one-field change against
its own pins. Preserve the discovery unit's matching `uca_state` reference.

The operator should retain the fixed bind and public announcement across
service restarts. Check the original transport fingerprint, UDP 42054
listener, separate witness and approved relay. Verify discovery after
the short locator leases expire to exercise the fixed contacts. Check
`path` per source. Successful direct access gives no evidence of relay
availability. Verify the certified parent independently.

From the original reader account run the following after `prepare-reader`.
Use the same site, on-disk contacts and existing identity as the follower.

```text
python3 -IB novovm-upgrade.py verify-discovery --site READER
```

The signed native client performs one discovery with its normal timeouts.
The command reports both transport fingerprints, authentication, path
kind if known, count of signed locators and the native public read referral
status for each source. An absent referral is reported as null. Even a
verified locator requires a separate authenticated state request to establish
that the provider actually serves the requested data. Partial success returns 1
with the per-source results. Zero authenticated sources fail in the
native client. This check does not change how followers handle an outage.
Verify the authenticated head separately. Do not infer installation or
state availability from a successful directory response.

The deployment owner runs the installer, then uses the original service
account's state directory to check the cached headers against the independent
canonical parent export. Set `XDG_STATE_HOME` to the existing absolute path
inside the service's filesystem namespace. Keep the original protected
systemd credentials, network restrictions and filesystem namespace.

```text
python3 -IB novovm-upgrade.py prepare-reader --site READER
python3 -IB novovm-upgrade.py verify-reader --site READER --height HEIGHT --parent-sha256 PARENT_FILE_SHA256
```

For read-only following set `public_read` to false and use the first command
below. An established public state provider instead sets it to true and
uses the second command with the existing launcher's host-derived capacity
and original absolute stop file if present. The third command is for the
separate discovery unit. Use the service manager's existing stop and start
sequence. Each launch replaces the hook with the signed Linux client.

```text
python3 -IB novovm-upgrade.py run-follower --site READER
python3 -IB novovm-upgrade.py run-follower --site READER --public-read-max-state-nodes "$capacity"
python3 -IB novovm-upgrade.py run-discovery --site READER
```

After each restart compare the running image and loaded core, confirm the
original transport fingerprint and a fresh authenticated discovery response
from that source, and repeat `verify-reader` for the latest certified
height. A reply from the other contact alone does not qualify this one.
Keep the two discovery services separate from B's consensus process.
