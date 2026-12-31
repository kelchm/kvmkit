# SPDX-License-Identifier: MIT
"""Collect an unsigned board build in a fresh Nix output, without any signing inputs."""

import filecmp
import hashlib
import json
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path


def verify_component(component, update, spec):
    # Rugix 1.5.1 omits components on unpack. Check the actual build input, then
    # reproduce the bundle so a mismatched input or sidecar cannot vouch for it.
    expected = {
        "id": "kvmkit-os",
        "version": spec["version"],
        "provides": [
            {"id": "kvmkit.board", "value": spec["boardId"]},
            {"id": "kvmkit.security-epoch", "version": f"{spec['securityEpoch']}.0.0"},
        ],
    }
    if tomllib.loads(component.read_text()) != expected:
        raise ValueError("unexpected kvmkit-os component")
    with tempfile.TemporaryDirectory() as tmp:
        tree = Path(tmp) / "bundle"
        rebuilt = Path(tmp) / "rebuilt.rugixb"
        subprocess.run(["rugix-bundler", "unpack", update, tree], check=True)
        (tree / "components").mkdir()
        shutil.copyfile(component, tree / "components/kvmkit-os.toml")
        subprocess.run(["rugix-bundler", "bundle", tree, rebuilt], check=True)
        if not filecmp.cmp(rebuilt, update, shallow=False):
            raise ValueError("bundle differs from verified component and payloads")


def stage(spec_file, verification, image, bundle, component, out):
    spec = json.loads(spec_file.read_text())
    board_id = spec["boardId"]
    if not re.fullmatch(r"[a-z0-9]+(-[a-z0-9]+)*", board_id):
        raise ValueError("invalid board ID")
    install_files = spec.pop("installFiles")
    field = spec.pop("identityField")
    if not isinstance(install_files, dict) or not install_files:
        raise ValueError("missing install set")
    identity = json.loads(verification.read_text()).get(field)
    if not field or not isinstance(identity, str) or not identity.strip():
        raise ValueError("missing verified image identity")

    expected = {
        "board_id": board_id,
        "version": spec["version"],
        "security_epoch": spec["securityEpoch"],
        "signed": False,
    }
    metadata = json.loads((bundle / "metadata.json").read_text())
    if (
        metadata != expected
        or metadata["signed"] is not False
        or type(metadata["security_epoch"]) is not int
    ):
        raise ValueError("unexpected board, version, epoch or signing state in bundle metadata")

    update = bundle / "update.rugixb"
    bundle_hash = subprocess.check_output(["rugix-bundler", "hash", update], text=True).strip()
    if not bundle_hash or (bundle / "update.rugixb-hash").read_text().strip() != bundle_hash:
        raise ValueError("Rugix bundle hash mismatch")
    signatures = subprocess.check_output(["rugix-bundler", "signatures", "list", update], text=True)
    if signatures.strip() != "No signatures found":
        raise ValueError("staging only accepts unsigned bundles")

    verify_component(component, update, spec)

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
