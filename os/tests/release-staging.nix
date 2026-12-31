# SPDX-License-Identifier: MIT
# A one-file install and a real, tiny unsigned Rugix bundle. No physical target is added.
{ pkgs, rugix }:

let
  boardId = "test-disk";
  version = import ../version.nix;
  mkBundle = pkgs.callPackage ../updater/mk-bundle.nix { inherit rugix; };
  bundle = mkBundle {
    inherit boardId version;
    rootfsImage = pkgs.writeTextDir "rootfs.verity.img" "fixture";
  };
  spec = pkgs.writeText "staging-example.json" (builtins.toJSON {
    inherit boardId version;
    board = { layoutVersion = 2; bootFormat = "disk"; };
    securityEpoch = 1;
    sourceRevision = null;
    installFiles."disk.img" = "disk";
    identityField = "disk_id";
  });
in
pkgs.runCommand "test-release-staging" {
  nativeBuildInputs = [ pkgs.python3 pkgs.jq rugix ];
} ''
  set -euo pipefail
  mkdir image
  printf fixture > image/disk.img
  printf unrelated > image/other
  echo '{"disk_id":"sample-image"}' > verified.json
  cp -r ${bundle} bundle
  chmod -R u+w bundle

  stage() {
    python3 ${../image/stage-release.py} "$1" verified.json image bundle "$2"
  }

  stage ${spec} good
  result=good/${boardId}
  cmp image/disk.img "$result/install/disk.img"
  cmp bundle/update.rugixb "$result/update/unsigned.rugixb"
  test ! -e "$result/install/other"
  (cd "$result"; sha256sum -c SHA256SUMS)
  jq -e --arg digest "$(sha256sum image/disk.img | cut -d' ' -f1)" '
    .publishable == false and .boardId == "test-disk" and .board.layoutVersion == 2
    and .imageIdentity.disk_id == "sample-image" and .sourceRevision == null
    and (.artifacts | length) == 2 and .artifacts[0].sha256 == $digest
    and .artifacts[0].size == 7 and .artifacts[1].role == "unsigned-update"
  ' "$result/manifest.json" >/dev/null

  reject() {
    if stage "$1" bad 2>err; then
      echo "accepted invalid fixture: $2" >&2
      exit 1
    fi
    grep -Fq "$2" err || { cat err >&2; exit 1; }
    rm -rf bad
  }
  for change in '.boardId = "other"' '.version = "0.0.0-test"' '.securityEpoch += 1'; do
    jq "$change" ${spec} > changed.json
    reject changed.json "bundle metadata"
  done
  jq '.installFiles = {"../other": "disk"}' ${spec} > changed.json
  reject changed.json "invalid install filename"
  jq '.installFiles = {}' ${spec} > changed.json
  reject changed.json "missing verified image identity or install set"
  echo invalid > bundle/update.rugixb-hash
  reject ${spec} "Rugix bundle hash mismatch"
  cp "$result/manifest.json" "$out"
''
