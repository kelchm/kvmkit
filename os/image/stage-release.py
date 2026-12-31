# SPDX-License-Identifier: MIT
"""Collect an unsigned board build in a fresh Nix output, without any signing inputs."""

import hashlib
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path


def stage(spec_file, verification, image, bundle, out):
    spec = json.loads(spec_file.read_text())
    board_id = spec["boardId"]
    if not re.fullmatch(r"[a-z0-9]+(-[a-z0-9]+)*", board_id):
        raise ValueError("invalid board ID")
    install_files = spec.pop("installFiles")
    field = spec.pop("identityField")
    identity = json.loads(verification.read_text())[field]
    if not isinstance(identity, str) or not identity.strip() or not install_files:
        raise ValueError("missing verified image identity or install set")

    expected = {
        "board_id": board_id,
        "version": spec["version"],
        "security_epoch": spec["securityEpoch"],
        "signed": False,
    }
    metadata = json.loads((bundle / "metadata.json").read_text())
    if metadata != expected or metadata["signed"] is not False:
        raise ValueError("unexpected board, version, epoch or signing state in bundle metadata")

    update = bundle / "update.rugixb"
    bundle_hash = subprocess.check_output(["rugix-bundler", "hash", update], text=True).strip()
    if not bundle_hash or (bundle / "update.rugixb-hash").read_text().strip() != bundle_hash:
        raise ValueError("Rugix bundle hash mismatch")
    signatures = subprocess.check_output(["rugix-bundler", "signatures", "list", update], text=True)
    if signatures.strip() != "No signatures found":
        raise ValueError("staging only accepts unsigned bundles")

    artifacts = []
    root = out / board_id
    root.mkdir(parents=True)

    def add(source, relative, role):
        if not source.is_file() or source.is_symlink() or not source.stat().st_size:
            raise ValueError(f"expected a nonempty regular file for {relative}")
        dest = root / relative
        dest.parent.mkdir(exist_ok=True)
        shutil.copyfile(source, dest)
        with dest.open("rb") as file:
            digest = hashlib.file_digest(file, "sha256").hexdigest()
        artifacts.append(
            {"path": relative, "role": role, "size": dest.stat().st_size, "sha256": digest}
        )

    for name, role in sorted(install_files.items()):
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", name):
            raise ValueError(f"invalid install filename: {name}")
        if not isinstance(role, str) or not role.strip() or role == "unsigned-update":
            raise ValueError("invalid install artifact role")
        add(image / name, f"install/{name}", role)
    add(update, "update/unsigned.rugixb", "unsigned-update")
    manifest = {
        **spec,
        "schema": "kvmkit-staging-v1",
        "publishable": False,
        "imageIdentity": {field: identity},
        "rugixBundleHash": bundle_hash,
        "artifacts": artifacts,
    }
    (root / "manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
    (root / "SHA256SUMS").write_text("".join(f"{a['sha256']}  {a['path']}\n" for a in artifacts))


if __name__ == "__main__":
    stage(*map(Path, sys.argv[1:]))
