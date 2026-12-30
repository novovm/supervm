#!/usr/bin/env python3
"""Install an issued release beside the running node. Only the deployment owner switches."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import runpy
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
from types import SimpleNamespace
from urllib.parse import urlsplit
from urllib.request import build_opener, HTTPRedirectHandler
import zipfile

verify = SimpleNamespace(**{k: v for k, v in runpy.run_path(
    str(Path(__file__).with_name("novovm-verify-release.py"))).items() if not k.startswith("_")})
require = verify.require
digest = verify.digest
OS = {"win32": "windows", "linux": "linux"}.get(sys.platform)
EXE = ".exe" if OS == "windows" else ""


def read(path, limit=4 << 20):
    info = verify.plain(path)
    require(stat.S_ISREG(info.st_mode) and info.st_size <= limit, "Invalid or oversized input")
    return verify.load_json(path.read_bytes())


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def durable(path, data):
    with path.open("xb") as out:
        out.write(data)
        out.flush()
        os.fsync(out.fileno())


def sync_dir(path):
    if os.name != "nt":
        fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        raise ValueError("Use a direct HTTPS distribution endpoint")


def distribution_file(source, name):
    # Only deployment-controlled locations. The remote cannot name another URL,
    # script, installation path, signing key or recovery database.
    require(re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]+", name), "Invalid artifact name")
    if Path(source).is_absolute():
        path = Path(source) / name
        require(stat.S_ISREG(verify.plain(path).st_mode), "Expected a local release file")
        stream = path.open("rb")
    else:
        parts = urlsplit(source)
        require(parts.scheme == "https" and parts.hostname and not
                (parts.username or parts.password or parts.query or parts.fragment),
                "Expected an HTTPS directory or absolute local mirror")
        stream = build_opener(NoRedirect()).open(source.rstrip("/") + "/" + name, timeout=60)
        if stream.status != 200:
            stream.close()
            raise ValueError("Incomplete release download")
    return stream


def fetch(source, name, output, size, pin):
    h = hashlib.sha256()
    with distribution_file(source, name) as stream, output.open("xb") as out:
        left = size
        while left:
            chunk = stream.read(min(left, 1 << 20))
            require(chunk, "Truncated release")
            left -= len(chunk)
            h.update(chunk)
            out.write(chunk)
        require(not stream.read(1) and h.hexdigest() == pin, "Release length or SHA-256 mismatch")
        out.flush()
        os.fsync(out.fileno())


def unpack(archive, root, remaining):
    # The transport archive is already pinned. Extract regular files only, then
    # match the entire resulting tree to the director-signed manifest.
    seen = set()
    root.mkdir()
    windows = OS == "windows"
    with (zipfile.ZipFile(archive) if windows else tarfile.open(archive, "r:gz")) as src:
        for item in (src.infolist() if windows else src):
            if windows:
                name, size = item.filename, item.file_size
                require(not item.is_dir() and stat.S_IFMT(item.external_attr >> 16)
                        in (0, stat.S_IFREG), "Unexpected ZIP entry")
            else:
                name, size = item.name, item.size
                require(item.isreg() and not item.sparse, "Unexpected tar entry")
            parts = name.split("/")
            require(all(p and p not in (".", "..") and not p.endswith((".", " "))
                        and not any(c in p for c in "\\:\x00")
                        and p.split(".")[0].upper() not in {"CON", "AUX", "PRN", "NUL",
                            *(f"{d}{i}" for d in ("COM", "LPT") for i in range(1, 10))}
                        for p in parts) and name.casefold() not in seen, "Unsafe or duplicate member")
            seen.add(name.casefold())
            require(0 <= size <= remaining, "Unpacked size exceeds release")
            remaining -= size
            dest = root.joinpath(*parts)
            dest.parent.mkdir(parents=True, exist_ok=True)
            with (src.open(item) if windows else src.extractfile(item)) as inp, dest.open("xb") as out:
                shutil.copyfileobj(inp, out, 1 << 20)
                require(out.tell() == size, "Truncated archive member")
                if not windows:
                    os.fchmod(out.fileno(), 0o755 if item.mode & 0o111 else 0o644)
                out.flush()
                os.fsync(out.fileno())
    require(remaining == 0, "Wrong unpacked size")
    if not windows:
        for folder, _, _ in os.walk(root, topdown=False):
            sync_dir(folder)


def validate_issuer(site, plan, folder):
    path = folder / "DirectorRelease.json"
    require(digest(path) == plan["director_sha256"], "Unexpected issuance")
    lib = Path(site["trusted_aoem"])
    require(lib.is_absolute() and not lib.resolve().is_relative_to(Path(site["root"]).resolve()),
            "Verification must use an independent installed AOEM")
    args = SimpleNamespace(director_release=path, trusted_aoem=lib,
                           trusted_aoem_sha256=site["trusted_aoem_sha256"])
    signed = verify.verify_director(args, {})
    require(hashlib.sha256(signed).hexdigest() == plan["release"], "Wrong upgrade")
    issued = read(path, 32768)["upgrade"]
    require((issued["previous"], issued["next"]) == (16, 17), "Expected V16 to V17")
    return issued


def validate_package(plan, issued, folder):
    package = folder / "package"
    args = SimpleNamespace(novovm_commit=plan["novovm_commit"], aoem_commit=plan["aoem_commit"])
    setattr(args, OS, package)
    _, data = verify.verify_package(args, OS)
    require(verify.platform_pins(data) == issued[OS], "Package differs from signed upgrade")
    return data


def install(site, plan, root, allow_fetch):
    dest = root / plan["release"]
    if dest.exists():
        require(stat.S_ISDIR(verify.plain(dest).st_mode), "Invalid installation")
        issued = validate_issuer(site, plan, dest)
        return dest, issued, validate_package(plan, issued, dest)
    require(allow_fetch, "Release not installed")
    src = site["source"]
    archive = plan[OS]
    require(shutil.disk_usage(root).free > archive["bytes"] + archive["unpacked_bytes"],
            "Insufficient space for this release")
    with tempfile.TemporaryDirectory(dir=root, prefix=".pending-") as temp:
        stage = Path(temp) / "release"
        stage.mkdir()
        fetch(src, "DirectorRelease.json", stage / "DirectorRelease.json",
              plan["director_bytes"], plan["director_sha256"])
        issued = validate_issuer(site, plan, stage)
        blob = Path(temp) / "archive"
        fetch(src, archive["name"], blob, archive["bytes"], archive["sha256"])
        unpack(blob, stage / "package", archive["unpacked_bytes"])
        data = validate_package(plan, issued, stage)
        sync_dir(stage)
        stage.rename(dest)
        sync_dir(root)
    return dest, issued, data


def native_env(package, loader, pin):
    env = os.environ.copy()
    for name in ("AOEM_DLL_MANIFEST", "NOVOVM_AOEM_MANIFEST"):
        env[name], env[name + "_REQUIRED"] = str(loader), "1"
    env["NOVOVM_B2_AOEM_SHA256"] = pin
    env["NOVOVM_AOEM_DLL"] = str(core(package))
    env["NOVOVM_AOEM_ROOT"] = str(package / "aoem")
    env["NOVOVM_AOEM_RUNTIME_PROFILE"] = str(package / "aoem/config/aoem-runtime-profile.json")
    for name in ("NOVOVM_AOEM_PLUGIN_DIR", "NOVOVM_AOEM_PLUGIN_DIRS", "AOEM_FFI_PLUGIN_DIR",
                 "AOEM_FFI_PLUGIN_DIRS", "AOEM_FFI_PERSIST_PLUGIN_DIR", "AOEM_FFI_WASM_PLUGIN_DIR",
                 "AOEM_FFI_ZKVM_PLUGIN_DIR", "AOEM_FFI_MLDSA_PLUGIN_DIR"):
        env[name] = str(package / "aoem" / OS / "core/plugins")
    env["NOVOVM_AOEM_VARIANT"] = "core"
    return env


def core(package):
    return package / "aoem" / OS / "core/bin" / ("aoem_ffi.dll" if EXE else "libaoem_ffi.so")


def validator_id(member):
    return hashlib.sha256(b"novovm-round-bft/v2/mldsa65/validator-id\0" +
                          verify.octets(member["public_key"], 1952)).hexdigest()


def original(site):
    path = Path(site["node_config"])
    require(path.is_absolute() and digest(path) == site["node_config_sha256"],
            "Original node configuration changed")
    cfg = read(path)
    require(cfg["profile"] == "native_execution_tick" and cfg["key_storage"] == "protected_v1"
            and cfg["genesis"]["chain_id"] == verify.CHAIN
            and cfg["business_activation"]["activation"]["next"]["semantic_version"] == 16,
            "Expected original protected V16 node")
    require(all(Path(cfg[key]).is_absolute() for key in
                ("database", "signing_key_file", "transport_key_file", "novonet_config_file")),
            "Relocating a relative custody or state path is forbidden")
    local = [v for v in cfg["genesis"]["validators"]
             if all(v["public_key"] != p["public_key"] for p in cfg["peers"])]
    require(len(local) == 1 and validator_id(local[0]) == site["validator_id"],
        "Site is not the original validator")
    return cfg


def progress(site):
    p = read(Path(site["progress"]))
    head = p["head"]
    require(p["chain_id"] == verify.CHAIN and p["rpc_indexed_height"] == head["height"]
            and p["current_height"] == head["height"] + 1 and not p["projection_error"]
            and not p["recovery_in_progress"] and p["execution_failures"] == p["pending"] == 0,
            "Unready node, outstanding work or recovery in progress")
    state = p["consensus_diagnostic"]["local_progress"]
    require(state["height"] == p["current_height"] and not any(state[k] for k in
            ("business_active", "business_failures", "pending_journal", "outbox_pending",
             "recovering", "frozen")), "Outstanding consensus work")
    return head


def same_parent(transition, head):
    ctx = transition["context"]
    require(ctx["height"] == head["height"] + 1 and ctx["parent_block_hash"] == head["block_hash"]
            and ctx["parent_decision_hash"] == head["decision_hash"]
            and transition["parent_state_root"] == head["state_root"]
            and transition["parent_receipt_root"] == head["receipt_batch_commitment"]
            and transition["parent_state_version"] == head["state_version"],
            "Certified activation parent moved")


def once(path, data):
    if path.exists():
        require(stat.S_ISREG(verify.plain(path).st_mode) and path.read_bytes() == data,
                "Conflicting retained file")
    else:
        durable(path, data)
        sync_dir(path.parent)


def run_cli(base, command, params, env):
    proc = subprocess.run([*base, command, *params], env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
    if proc.returncode:
        reason = f"native exit {proc.returncode}"
        try:
            reason = verify.load_json(proc.stderr)["error"]["message"]
        except (ValueError, KeyError, TypeError):
            pass
        raise ValueError(f"{command}: {reason}")
    result = verify.load_json(proc.stdout)
    require(result["ok"] is True and result["command"] == "native-business-activation"
            and result["data"]["action"] == command, "Unexpected native receipt")
    return result["data"]


def confirmation_path(folder, release, subject):
    path = folder / f"{release}-{subject}.json"
    # All three identifiers must be kept in full, even beyond MAX_PATH.
    if os.name == "nt" and not str(path).startswith("\\\\"):
        path = Path("\\\\?\\" + str(path))
    return path


def checked_folder(path):
    require(path.is_absolute() and ".." not in path.parts, "Expected an absolute service directory")
    for part in (path, *path.parents):
        require(stat.S_ISDIR(verify.plain(part).st_mode), "Invalid service directory")
    return path


def read_confirmation(path, signer):
    info = verify.plain(path)
    require(stat.S_ISREG(info.st_mode) and 0 < info.st_size <= 32 << 10,
            "Invalid confirmation size or type")
    raw = path.read_bytes()
    vote = verify.load_json(raw)
    require(isinstance(vote, dict) and set(vote) == {"signer", "signature"}
            and verify.octets(vote["signer"]).hex() == signer,
            "Wrong validator or unexpected confirmation fields")
    verify.octets(vote["signature"], 3309)
    return raw


def publish_confirmation(path, raw):
    # Never expose a partial response to the collector. A repeated delivery
    # can repair a missed transfer but cannot change an existing response.
    if not path.exists():
        with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
            ready = Path(tmp) / "vote"
            durable(ready, raw)
            try:
                os.link(ready, path)
            except FileExistsError:
                pass
            sync_dir(path.parent)
    info = verify.plain(path)
    require(stat.S_ISREG(info.st_mode) and info.st_size == len(raw) and path.read_bytes() == raw,
            "Conflicting public confirmation")


def acknowledge(site, release, result, current, approve):
    """Consume a release event only in the original protected validator job."""
    signer, subject = result["validator_id"], result["subject_sha256"]
    require(site.get("outbox") and site.get("confirmation_mirror"),
            "Configure the original validator outbox and public confirmation mirror")
    outbox = checked_folder(Path(site["outbox"]))
    folder = checked_folder(Path(site["confirmation_mirror"]) / signer)
    require(not outbox.is_relative_to(folder) and not folder.is_relative_to(outbox),
            "Never publish the protected outbox")
    target = confirmation_path(folder, release, subject)
    output = confirmation_path(outbox, release, subject)
    reserved = output.with_suffix(".reserved")
    retained = output.exists()
    if not retained:
        require(not target.exists() and not reserved.exists() and not output.with_suffix(".signing").exists(),
                "Prior publication or interrupted confirmation. Reconcile without signing")
        current()
        durable(reserved, encode(result))
        sync_dir(reserved.parent)
        # The native writer uses create_new. Only promote a complete, successful
        # result. A crash before promotion leaves the reservation in force.
        pending = output.with_suffix(".signing")
        vote = approve(pending)
        require(vote["subject_sha256"] == subject and verify.octets(vote["signer"]).hex() == signer,
                "Native confirmation does not match the reviewed event")
        raw = read_confirmation(pending, signer)
        current()
        publish_confirmation(output, raw)
        pending.unlink()
    else:
        require(read(reserved, 4096) == result, "Mismatched confirmation reservation")
        raw = read_confirmation(output, signer)
    current()
    publish_confirmation(target, raw)
    current()
    return dict(result, confirmation=str(target), sha256=hashlib.sha256(raw).hexdigest(),
                reused=retained)


def collect_confirmations(mirror, members, release, subject, staging):
    """Snapshot only the current native outbox files. The CLI checks signature and weight."""
    votes = []
    for signer in sorted(validator_id(m) for m in members):
        folder = mirror / signer
        path = confirmation_path(folder, release, subject)
        try:
            require(stat.S_ISDIR(verify.plain(folder).st_mode), "Invalid confirmation directory")
            raw = read_confirmation(path, signer)
        except FileNotFoundError:
            continue
        copy = staging / f"{signer}.json"
        durable(copy, raw)
        votes.extend(("--approval", copy))
    require(votes, f"No confirmations for release {release} and subject {subject}")
    return votes


def fleet_ready(folder, members, issued, release, result, info):
    """Use only the deployment supervisor's authenticated per-host receipts."""
    checked_folder(folder)
    ids = {validator_id(member) for member in members}
    require(len(ids) == len(members) and result["validator_id"] in ids, "Wrong release roster")
    subject = result["subject_sha256"]
    missing = []
    for signer in sorted(ids):
        path = folder / f"{subject}-{signer}.json"
        if not path.exists():
            missing.append(signer)
            continue
        receipt = read(path, 8192)
        require(receipt.get("fleet_state", "waiting") == "waiting"
                and receipt["action"] == "prepare" and receipt["notified"] is False
                and receipt["missing"] == [] and receipt["release"] == release
                and receipt["validator_id"] == signer and receipt["height"] == result["height"]
                and receipt["subject_sha256"] == subject
                and receipt["confirmation_job"] == f"NOVOVM-{verify.CHAIN}-confirm-{signer}",
                "Unready or mismatched validator receipt")
        platform_id = receipt["platform"]
        require(platform_id in ("windows", "linux")
                and verify.platform_pins(receipt) == issued[platform_id],
                "Validator receipt is not for an issued platform")
        if signer == result["validator_id"]:
            require(platform_id == OS and verify.platform_pins(info) == issued[OS],
                    "Local installation differs from fleet receipt")
    return missing


def activation(args, site, root, directory, issued, info, cfg, env):
    package = directory / "package"
    pre = directory / "predecessor.json"
    config = {**cfg, "library": str(core(package))}
    # Privileged installation writes only side-by-side files. The validator
    # account can read them but never needs write access to executable files.
    if args.action in ("prepare", "switch"):
        once(pre, encode(config))
    require(read(pre) == config, "Changed predecessor")
    anchor = Path(site["anchor"])
    require(digest(anchor) == site["anchor_sha256"], "Anchor changed")
    base = [package / "bin" / ("novovmctl" + EXE), "native-business-activation",
            "--node-config", pre, "--library-sha256", info["aoem_runtime_sha256"],
            "--preceding-parent", site["preceding_parent"], "--preceding-parent-sha256",
            site["preceding_parent_sha256"].lower(), "--finalized-anchor", anchor,
            "--target-semantic-version", "17"]
    profile = ["--profile", site["profile"], "--profile-sha256", site["profile_sha256"].lower()]
    head = progress(site)
    review = run_cli(base, "prepare-private-payment", profile, env)
    same_parent(review["activation"], head)
    require(review["rules_sha256"] == issued["rules_sha256"], "Unsigned rule transition")
    subject = review["subject_sha256"]
    require(progress(site) == head, "Head advanced during prepare")
    require(re.fullmatch(r"[0-9a-f]{64}", subject), "Invalid transition digest")
    result = dict(subject_sha256=subject, height=head["height"] + 1, validator_id=site["validator_id"])
    event = directory / f"confirm-{subject}.json"
    if args.action == "prepare":
        missing = [key for key in ("outbox", "confirmation_mirror") if not site.get(key)]
        name = f"NOVOVM-{verify.CHAIN}-confirm-{site['validator_id']}"
        fleet = getattr(args, "fleet", None)
        notify = args.notify
        if fleet is not None:
            require(not missing, "Missing automatic confirmation configuration")
            outbox = checked_folder(Path(site["outbox"]))
            public = checked_folder(Path(site["confirmation_mirror"]) / site["validator_id"])
            require(fleet == Path(site["fleet_receipts"])
                    and all(not fleet.resolve().is_relative_to(p.resolve()) for p in
                            (outbox, Path(site["confirmation_mirror"]), root, Path(cfg["database"])))
                    and (not Path(site["source"]).is_absolute()
                         or not fleet.resolve().is_relative_to(Path(site["source"]).resolve())),
                    "Expected separate deployment-controlled receipt directory")
            retained = confirmation_path(outbox, directory.name, subject)
            published = confirmation_path(public, directory.name, subject)
            if any(p.exists() for p in (event, retained, retained.with_suffix(".reserved"),
                                         retained.with_suffix(".signing"), published)):
                return dict(result, confirmation_job=name, missing=missing, notified=False,
                            fleet_state="reconcile_existing_event")
            waiting = fleet_ready(fleet, cfg["genesis"]["validators"], issued, directory.name,
                                  result, info)
            require(original(site) == cfg and progress(site) == head, "Stale fleet preparation")
            if waiting:
                return dict(result, confirmation_job=name, missing=missing, notified=False,
                            fleet_state="waiting", waiting_for=waiting)
            notify = True
        if notify:
            require(not missing, f"Missing validator configuration: {', '.join(missing)}")
            checked_folder(Path(site["outbox"]))
            checked_folder(Path(site["confirmation_mirror"]) / site["validator_id"])
            require(original(site) == cfg and progress(site) == head, "Stale release event")
            if fleet is None:
                once(event, encode(result))
            else:
                # Exclusive creation prevents concurrent deliveries starting the job twice.
                durable(event, encode(result))
                sync_dir(event.parent)
            # The protected job is installed once by the service owner. Its
            # executable, arguments, plan and identity never come from the feed.
            command = ([Path(os.environ["SystemRoot"]) / "System32/schtasks.exe",
                        "/Run", "/TN", name] if EXE else
                       ["/usr/bin/systemctl", "start", "--no-block", name + ".service"])
            proc = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
            require(proc.returncode == 0, f"Cannot start original validator job {name}")
        return dict(result, confirmation_job=name, missing=missing, notified=notify)
    bound = [*base, "--director-release", directory / "DirectorRelease.json",
             "--node-binary", package / "bin" / ("novovm-node" + EXE),
             "--release-manifest", package / verify.MANIFEST]
    common = [*profile, "--subject-sha256", subject]
    if args.action == "acknowledge":
        def current():
            require(read(event, 4096) == result and original(site) == cfg and progress(site) == head,
                    "No matching prepared event or stale parent")

        def sign(path):
            return run_cli(bound, "approve-private-payment", [*common, "--output", path], env)

        return acknowledge(site, directory.name, result, current, sign)
    if args.action in ("assemble", "switch") and args.approval:
        require(args.certificate, "Provide a new certificate output")
        votes = [arg for f in args.approval for arg in ("--approval", f)]
        reply = run_cli(bound, "assemble-private-payment",
                        [*common, *votes, "--output", args.certificate], env)
        require(reply["subject_sha256"] == subject and progress(site) == head,
                "Stale certificate, do not distribute")
        result.update(certificate_sha256=digest(args.certificate),
                      confirmations=reply["approval_count"])
        if args.action == "assemble":
            return result

    publish = None
    if args.action == "assemble":
        # Mirror receives public confirmations only. A delayed event must
        # requalify the existing certificate, never replace a quorum in use.
        mirror = Path(site["source"])
        require(mirror.is_absolute() and ".." not in mirror.parts,
                "Automatic assembly requires a protected local distribution directory")
        for path in (mirror, *mirror.parents):
            require(stat.S_ISDIR(verify.plain(path).st_mode), "Invalid distribution directory")
        target = mirror / f"V17-{subject}.json"
        if target.exists():
            certificate = read(target, 1 << 20)
        else:
            with tempfile.TemporaryDirectory(dir=root) as temp:
                stage = Path(temp)
                votes = collect_confirmations(mirror, cfg["genesis"]["validators"],
                                              directory.name, subject, stage)
                candidate = stage / "certificate.json"
                reply = run_cli(bound, "assemble-private-payment",
                                [*common, *votes, "--output", candidate], env)
                require(reply["subject_sha256"] == subject and progress(site) == head,
                        "Parent changed during assembly")
                certificate = read(candidate, 1 << 20)
                publish = target
    elif args.certificate:
        certificate = read(args.certificate, 1 << 20)
    else:
        # Derive the only candidate from the authenticated local tip. The
        # distributor has no role in selecting the boundary or its signers.
        with distribution_file(site["source"], f"V17-{subject}.json") as stream:
            raw = stream.read((1 << 20) + 1)
        require(len(raw) <= 1 << 20, "Oversized activation certificate")
        certificate = verify.load_json(raw)
    require(isinstance(certificate, dict)
            and certificate.get("director_release") == read(directory / "DirectorRelease.json")
            and certificate["activation"] == review["activation"]
            and certificate["private_payment_profile"] == review["profile"]
            and certificate["predecessor"] == config["business_activation"],
            "Certificate, release, profile or history differs")
    # Snapshot the exact certificate being checked. Never re-read a downloaded
    # file between detached recovery and publication of the selected config.
    with tempfile.TemporaryDirectory(dir=root) as temp:
        pinned = Path(temp) / "certificate.json"
        durable(pinned, encode(certificate))
        recovered = run_cli(base, "review-existing", [
            "--subject-sha256", subject, "--certificate", pinned,
            "--database-copy", args.database_copy, "--validator-id", site["validator_id"]], env)["recovered"]
        require(recovered["head"] == head and recovered["semantic_version"] == 17
                and bytes(recovered["validator"]).hex() == site["validator_id"]
                and progress(site) == head, "Detached recovery mismatch or stale parent")
        if args.action == "assemble":
            if publish is not None:
                # Same filesystem, never expose partial bytes or replace another event.
                with tempfile.TemporaryDirectory(dir=mirror) as work:
                    ready = Path(work) / target.name
                    durable(ready, pinned.read_bytes())
                    require(original(site) == cfg and progress(site) == head,
                            "Original node or parent changed before publication")
                    os.link(ready, publish)
                    sync_dir(mirror)
            require(read(target, 1 << 20) == certificate and progress(site) == head,
                    "Reconcile distribution and parent before rollout")
            result.update(certificate_sha256=digest(target), confirmations=len(certificate["approvals"]),
                          published=publish is not None)
        if args.action == "switch":
            require(progress(site) == head and original(site) == cfg,
                    "Node changed during qualification")
            # Only the deployment coordinator invokes this after all owners
            # drained. Never edit the original service, journal or database.
            chosen = Path(temp) / "selected.json"
            durable(chosen, encode({**config, "business_activation": certificate}))
            selected = root / "selected.json"
            if selected.exists():
                require(read(selected) == read(chosen), "Different selection already exists")
            else:
                os.link(chosen, selected)
                sync_dir(root)
    return dict(result, selected=args.action == "switch", recovered=True)


def launch(site, root, directory, issued, config, env):
    # Called by the original foreground supervisor. Restart is intentionally
    # independent of distribution availability and the current tip height.
    path = root / "selected.json"
    selected = read(path)
    cert = selected["business_activation"]
    package = directory / "package"
    require(cert["director_release"] == read(directory / "DirectorRelease.json")
            and cert["predecessor"] == config["business_activation"]
            and cert["activation"]["next"]["semantic_version"] == issued["next"]
            and selected == {**config, "library": str(core(package)), "business_activation": cert},
            "Selected owner, image or release differs")
    node = package / "bin" / ("novovm-node" + EXE)
    env.update(NOVOVM_NODE_MODE="native_execution_tick", NOVOVM_NATIVE_EXECUTION_START="existing",
               NOVOVM_NATIVE_EXECUTION_CONFIG=str(path),
               NOVOVM_NATIVE_EXECUTION_PIPELINE_PROGRESS_REPORT_PATH=site["progress"])
    # Resident startup independently checks the image, release, signatures,
    # activation history and journal. No shell, init path or fallback.
    if OS == "linux":
        os.execve(node, [str(node)], env)
    return subprocess.run([node, "--foreground-stop"], env=env).returncode


READER_ACTIONS = ("prepare-reader", "verify-reader", "verify-discovery", "run-follower", "run-discovery")


def pinned_config(path, pin):
    require(path.is_absolute() and stat.S_ISREG(verify.plain(path).st_mode),
            "Expected original read-service configuration")
    with path.open("rb") as f:
        raw = f.read((1 << 20) + 1)
    require(len(raw) <= 1 << 20 and hashlib.sha256(raw).hexdigest() == pin,
            "Read-service configuration changed")
    value = verify.load_json(raw)
    require(value["chain_id"] == verify.CHAIN and verify.octets(value["genesis"]) == verify.GENESIS
            and verify.octets(value["protocol"]) == verify.PROTOCOL, "Wrong read-service chain")
    return value


def add_direct_contacts(profile, reviewed):
    """Only fill missing addresses for the same two installed directory identities."""
    contacts = {verify.octets(s["transport_key"], 1952): s["contact"] for s in reviewed["seeds"]}
    require(len(contacts) == len(profile["seeds"]) == 2, "Expected two discovery sources")
    for seed in profile["seeds"]:
        contact = seed["contact"]
        approved = contacts.pop(verify.octets(seed["transport_key"], 1952), None)
        require(approved and contact["endpoint_key"] == approved["endpoint_key"]
                and contact["relays"] == approved["relays"],
                "Directory identity or relay differs from original profile")
        if approved["direct"] and contact["direct"] == []:
            contact["direct"] = approved["direct"]


def reader(args, site, plan, directory, result, env):
    # G and the discovery side of B use the already signed client. They
    # never need a validator configuration, signer, or voting database.
    package = directory / "package"
    client = package / "bin" / ("novovm-native-client" + EXE)
    pins = dict(library=str(core(package)), library_sha256=result["aoem_runtime_sha256"])
    source = Path(site["reader_profile"])
    profile = pinned_config(source, site["reader_profile_sha256"])
    if "directory_profile" in site:
        add_direct_contacts(profile, pinned_config(Path(site["directory_profile"]),
                                                   plan["directory_profile_sha256"]))
    for seed in profile["seeds"]:
        if seed.get("locator"):
            seed["locator"] = str(source.parent / seed["locator"])

    def staged(name, config):
        raw = encode(config)
        pin = hashlib.sha256(raw).hexdigest()
        path = directory / f"{name}-{pin}.json"
        if args.action == "prepare-reader":
            once(path, raw)
        require(stat.S_ISREG(verify.plain(path).st_mode) and digest(path) == pin,
                "Expected the prepared read-service configuration")
        return path, pin

    path, pin = staged("reader", {**profile, **pins})
    result.update(client_sha256=digest(client), reader_profile_sha256=pin)
    if "bootstrap" in site:
        boot = pinned_config(Path(site["bootstrap"]), site["bootstrap_sha256"])
        state = Path(boot["state_directory"])
        attached = boot.get("uca_state") or {}
        require(state.is_absolute() and attached.get("profile") == str(source)
                and attached.get("profile_sha256", "").lower() == site["reader_profile_sha256"]
                and set(attached) == {"profile", "profile_sha256"},
            "Bootstrap must already follow this certified profile")
        boot["uca_state"] = dict(profile=str(path), profile_sha256=pin)
        bootstrap, boot_pin = staged("bootstrap", {**boot, **pins})
        result.update(bootstrap_sha256=boot_pin)

    def check(*params):
        p = subprocess.run([client, path, *params], env=env, stdin=subprocess.DEVNULL,
                           stdout=subprocess.PIPE, check=False)
        require(p.returncode == 0, f"Native reader check failed ({p.returncode})")
        return verify.load_json(p.stdout)

    if args.action == "prepare-reader":
        receipt = check("check-installed-profile", pin)
        require(receipt["kind"] == "validated-installed-discovery-profile"
                and receipt["chain_id"] == verify.CHAIN and receipt["trusted_height"] == 0,
                "Invalid installed discovery profile")
    elif args.action == "verify-reader":
        # The original client verifies the complete cached proof prefix from
        # genesis. Never fetch, provision or substitute a locally asserted tip.
        with tempfile.TemporaryDirectory() as temp:
            export = Path(temp) / "parent.json"
            receipt = check("activation-parent", str(args.height), pin, export)
            require(receipt["kind"] == "pinned_native_chain_checkpoint"
                    and receipt["height"] == args.height
                    and receipt["sha256"] == digest(export) == args.parent_sha256,
                    "Reader checkpoint differs from the independently verified parent")
            result.update(height=args.height, parent_sha256=args.parent_sha256)
    else:
        require(OS == "linux" or args.action == "verify-discovery",
                "Read-service launch requires the original Linux supervisor")
        if args.action == "run-discovery":
            require("bootstrap" in site, "Missing original bootstrap configuration")
            required = ("transport.protected", "carrier.protected", "locator.json")
            command = [bootstrap, "run-discovery-bootstrap", boot_pin]
        else:
            base = Path(os.environ["LOCALAPPDATA" if OS == "windows" else "XDG_STATE_HOME"])
            require(base.is_absolute(), "Use the original follower state location")
            state = base / "NOVOVM" / "native-discovery" / (
                f"{verify.CHAIN}-0x{verify.GENESIS.hex()}-0x{verify.PROTOCOL.hex()}")
            required = ("transport.protected", "transport.sha256")
            command = [path, "follow-state", pin]
            if args.public_read_max_state_nodes is not None:
                command += ["--public-read-max-state-nodes", str(args.public_read_max_state_nodes)]
                if args.stop_file:
                    command.append(args.stop_file)
        require(stat.S_ISDIR(verify.plain(state).st_mode)
                and all(stat.S_ISREG(verify.plain(state / name).st_mode) for name in required),
                "Missing existing service identity or state")
        if args.action == "verify-discovery":
            # Native discovery tolerates partial availability. Report each
            # authenticated source separately without changing that policy.
            identity = (state / "transport.sha256").read_bytes()
            require(re.fullmatch(b"[0-9a-f]{64}", identity), "Invalid original reader fingerprint")
            receipt = check("discover", pin)
            sources = {hashlib.sha256(verify.octets(s["transport_key"], 1952)).hexdigest()
                       for s in profile["seeds"]}
            seen = set(receipt["authenticated_discovery_sources"])
            require(receipt["chain_id"] == verify.CHAIN and receipt["profile_sha256"] == pin
                    and receipt["transport_identity_sha256"] == identity.decode()
                    and len(sources) == 2 and seen and seen <= sources,
                    "Unexpected identity, profile or source in discovery result")
            paths = receipt["discovery_paths_at_authentication_by_source"]
            locators = receipt["signed_locators_by_source"]
            referrals = receipt.get("public_read_status_by_source", {})
            require(all(isinstance(table, dict) and set(table) <= seen
                        for table in (paths, locators, referrals)),
                    "Discovery evidence does not match authenticated sources")
            result["directories"] = {
                key: dict(authenticated=key in seen, path=paths.get(key, {}).get("path", {}).get("kind"),
                          locators=len(locators.get(key, [])), public_read_referral=referrals.get(key))
                for key in sorted(sources)}
            return
        os.execve(client, [str(client), *command], env)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("action", choices=("install", "prepare", "acknowledge", "assemble",
                                        "qualify", "switch", "run", *READER_ACTIONS))
    cli.add_argument("--site", required=True, type=Path, help="Trusted local operator settings")
    cli.add_argument("--notify", action="store_true", help="Start the original validator job after prepare")
    cli.add_argument("--fleet", type=Path, help="Reconcile protected original-host prepare receipts")
    cli.add_argument("--plan", type=Path, default=Path(__file__).with_name("novovm-v17.json"))
    cli.add_argument("--approval", type=Path, action="append")
    cli.add_argument("--certificate", type=Path)
    cli.add_argument("--database-copy", type=Path)
    cli.add_argument("--height", type=int)
    cli.add_argument("--parent-sha256")
    cli.add_argument("--public-read-max-state-nodes", type=int)
    cli.add_argument("--stop-file", type=Path)
    args = cli.parse_args()
    try:
        require(not args.notify or args.action == "prepare", "Only prepare may notify validators")
        require(args.fleet is None or (args.action == "prepare" and not args.notify),
                "Fleet preparation controls its own notification")
        require(OS and platform.machine().lower() in {"amd64", "x86_64"}, "Unsupported host")
        plan, site = read(args.plan), read(args.site)
        require((not args.approval or args.action in ("assemble", "switch"))
                and (not args.certificate or args.action in ("assemble", "qualify", "switch"))
                and (not args.database_copy or args.action in ("assemble", "qualify", "switch")),
                "Unexpected activation input")
        if args.public_read_max_state_nodes is not None or args.stop_file:
            require(args.action == "run-follower" and site.get("public_read") is True
                    and (args.public_read_max_state_nodes or 0) > 0
                    and (not args.stop_file or args.stop_file.is_absolute()),
                    "Public read serving requires the original role and host capacity")
        elif args.action == "run-follower":
            require(site.get("public_read") is False, "Specify the existing follower role and capacity")
        if args.action == "verify-reader":
            require(args.height and args.height > 0 and re.fullmatch(
                "[0-9a-f]{64}", args.parent_sha256 or ""), "Missing certified checkpoint")
        else:
            require(args.height is None and args.parent_sha256 is None, "Unexpected reader checkpoint")
        if args.action in ("qualify", "switch"):
            require(args.database_copy, "Missing detached database")
            require(not args.approval or args.certificate, "Missing certificate output")
        if args.action == "assemble":
            require((args.approval and args.certificate and not args.database_copy) or
                    (not args.approval and not args.certificate and args.database_copy),
                    "Supply approvals and an output, or a detached copy for automatic assembly")
        require(re.fullmatch("[a-f0-9]{64}", plan["release"]), "Invalid release name")
        root = Path(site["root"])
        require(root.is_absolute() and ".." not in root.parts, "Expected protected absolute root")
        for path in (root, *root.parents):
            require(stat.S_ISDIR(verify.plain(path).st_mode), "Expected plain release directory")
        installing = args.action in ("install", "prepare", "switch", "prepare-reader")
        directory, issued, info = install(site, plan, root, installing)
        package = directory / "package"
        pin = info["aoem_runtime_sha256"]
        loader = directory / "loader.json"
        mapping = encode({"entries": [{"name": "core", "dll": str(core(package)), "sha256": pin}]})
        if installing:
            once(loader, mapping)
        require(read(loader) == verify.load_json(mapping), "Changed AOEM loader")
        env = native_env(package, loader, pin)
        result = dict(action=args.action, platform=OS, release=directory.name, **info)
        if args.action in READER_ACTIONS:
            reader(args, site, plan, directory, result, env)
        elif args.action != "install":
            cfg = original(site)
            if args.action == "run":
                return launch(site, root, directory, issued, cfg, env)
            result.update(activation(args, site, root, directory, issued, info, cfg, env))
        print(encode(result).decode())
        if args.action == "verify-discovery" and not all(
                item["authenticated"] for item in result["directories"].values()):
            return 1
        return 0
    except (OSError, ValueError, KeyError, AttributeError, TypeError, OverflowError, RecursionError,
            zipfile.BadZipFile, tarfile.TarError, EOFError) as error:
        print(f"Upgrade stopped: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
