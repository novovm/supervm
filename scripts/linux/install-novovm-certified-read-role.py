#!/usr/bin/env python3
"""Validate and install the systemd drop-in for an original-chain read role."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

HEX = re.compile(r"[0-9a-f]{64}")
UNIT = re.compile(r"[a-zA-Z0-9_.@-]+\.service")
PATH = re.compile(r"/[a-zA-Z0-9_./-]+")
DROP_IN = "95-h8-certified-state-read.conf"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def regular_file(path):
    require(path.is_absolute() and not path.is_symlink() and path.is_file(),
            "deployment file must be an absolute regular file")
    require(str(path.resolve()) == str(path), "deployment file path must be canonical")
    return path


def pinned_file(path, sha256):
    data = regular_file(path).read_bytes()
    require(HEX.fullmatch(sha256) and digest(data) == sha256, "deployment artifact hash mismatch")
    return data


def inside(path):
    require(PATH.fullmatch(path) and ".." not in Path(path).parts, "invalid service path")
    return path


def drop_in_text(args, candidate):
    candidate_path = inside(args.service_config or str(args.config))
    if args.role == "validator-source":
        require(candidate_path == str(args.config), "validator configuration path must resolve on the host")
        require(candidate.get("public_state_sync") is True, "the original state query must be enabled")
        require(not candidate.get("public_finalized_bodies") and not candidate.get("public_asset_receipt_proofs"),
                "public finalized bodies and asset receipts are outside the state-read role")
        return '[Service]\nEnvironment="NOVOVM_NATIVE_EXECUTION_CONFIG={}"\n'.format(candidate_path)

    launcher = inside(args.launcher)
    require(candidate_path.startswith("/") and args.config == args.root / candidate_path.lstrip("/"),
            "reader config must match the path under its systemd root")
    code = pinned_file(args.root / launcher.lstrip("/"), args.launcher_sha256).decode("ascii")
    command = 'exec "{}" "{}" follow-state "{}" --public-read-max-state-nodes "$capacity"'.format(
        inside(args.client), candidate_path, args.config_sha256
    )
    require(code.splitlines()[-1] == command, "reader launcher does not use the pinned native state follower")
    service_root = subprocess.check_output(
        ["systemctl", "show", args.unit, "-p", "RootDirectory"], universal_newlines=True
    ).strip()
    require(service_root == "RootDirectory=" + str(args.root), "unexpected systemd reader root")
    return "[Service]\nExecStart=\nExecStart={}\n".format(launcher)


def validate(args):
    require(UNIT.fullmatch(args.unit), "expected a literal systemd service")
    require(args.chain_id > 0, "chain ID required")
    original = json.loads(pinned_file(args.base_config, args.base_sha256).decode("utf-8"))
    candidate = json.loads(pinned_file(args.config, args.config_sha256).decode("utf-8"))
    if args.role == "validator-source":
        require(candidate["genesis"]["chain_id"] == args.chain_id, "wrong original chain")
        require(candidate == dict(original, public_state_sync=True), "validator settings outside public state changed")
    else:
        require(candidate["chain_id"] == args.chain_id, "wrong original chain")
        require(HEX.fullmatch(args.state_source_sha256), "expected a pinned validator transport digest")
        source = [
            item["transport_public_key"] for item in original["verification"]["validators"]
            if digest(bytes(item["transport_public_key"])) == args.state_source_sha256
        ]
        require(len(source) == 1, "state source is not a unique installed validator transport identity")
        require(candidate == dict(original, lookup_transport_keys=source),
                "reader changed trust or addresses outside the approved validator pin")
    return drop_in_text(args, candidate)


def enact(path, content, apply):
    if path.exists():
        require(regular_file(path).read_text() == content, "existing drop-in differs from the reviewed plan")
        return "retained"
    if not apply:
        return "planned"
    require(path.parent.is_dir() and path.parent.resolve() == path.parent, "systemd drop-in directory is missing or linked")
    fd, name = tempfile.mkstemp(prefix=".novovm-read-", dir=str(path.parent))
    try:
        with os.fdopen(fd, "w") as out:
            os.fchmod(out.fileno(), 0o644)
            out.write(content)
            out.flush()
            os.fsync(out.fileno())
        os.link(name, str(path))
    finally:
        os.unlink(name)
    return "installed"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("role", choices=("validator-source", "public-reader"))
    parser.add_argument("--chain-id", required=True, type=int)
    parser.add_argument("--unit", required=True)
    parser.add_argument("--base-config", required=True, type=Path)
    parser.add_argument("--base-sha256", required=True)
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("--config-sha256", required=True)
    parser.add_argument("--root", type=Path, default=Path("/"))
    parser.add_argument("--service-config", default="")
    parser.add_argument("--state-source-sha256", default="")
    parser.add_argument("--launcher", default="")
    parser.add_argument("--launcher-sha256", default="")
    parser.add_argument("--client", default="")
    parser.add_argument("--apply", action="store_true", help="install the validated drop-in; restart is handled by systemd deployment")
    args = parser.parse_args()
    try:
        text = validate(args)
        path = Path("/etc/systemd/system") / (args.unit + ".d") / DROP_IN
        status = enact(path, text, args.apply)
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, "{}\n".format(error))
    print(json.dumps({"role": args.role, "chain_id": args.chain_id, "unit": args.unit, "drop_in": str(path),
                      "config_sha256": args.config_sha256, "status": status, "service_restarted": False},
                     sort_keys=True))


if __name__ == "__main__":
    main()
