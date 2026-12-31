# SPDX-License-Identifier: MIT
# Exercise the production collector on one file and a tiny Rugix bundle, without a real board.
{ pkgs, rugix }:

let
  boardId = "test-disk";
  version = import ../version.nix;
  mkBundle = pkgs.callPackage ../updater/mk-bundle.nix { inherit rugix; };
  rootfsImage = pkgs.writeTextDir "rootfs.verity.img" "fixture";
  bundle = mkBundle { inherit rootfsImage boardId version; };
  other = mkBundle { inherit rootfsImage boardId; version = "9.9.9-test"; securityEpoch = 2; };
  verification = pkgs.writeText "verified.json" ''{"disk_id":"sample-image"}'';
  image = pkgs.runCommand "example-disk" { } ''
    mkdir "$out"
    cp ${rootfsImage}/rootfs.verity.img "$out/disk.img"
    touch "$out/other"
  '';
  config = {
    system.nixos.version = "example";
    users.users.operator.openssh.authorizedKeys = { keys = [ ]; keyFiles = [ ]; };
    services.kvmkit = {
      package = { inherit version; };
      auth.declarativePath = null;
      tls = { certPath = null; keyPath = null; };
    };
    kvmkit.appliance = { securityEpoch = 1; rugixRootCerts = [ ]; };
  };
  stage = override: import ../image/stage-release.nix {
    inherit pkgs rugix boardId;
    sourceRevision = null;
    board = { layoutVersion = 2; bootFormat = "disk"; };
    checks.verify = verification;
    staging = {
      verificationCheck = "verify";
      installFiles."disk.img" = "disk";
      identityField = "disk_id";
    };
    appliance = {
      inherit image;
      config = pkgs.lib.recursiveUpdate config override;
      mkBundle = _: bundle;
    };
  };
  good = stage { };
  inherit (good) spec;
in
assert builtins.all (override: !(builtins.tryEval (stage override)).success) [
  { services.kvmkit.package.version = "different"; }
  { services.kvmkit.auth.declarativePath = "example"; }
  { services.kvmkit.tls.keyPath = "example"; }
  { users.users.operator.openssh.authorizedKeys.keys = [ "example" ]; }
  { users.users.operator.openssh.authorizedKeys.keyFiles = [ "example" ]; }
  { users.users.operator.hashedPasswordFile = "example"; }
  { kvmkit.appliance.rugixRootCerts = [ "example" ]; }
];
pkgs.runCommand "test-release-staging" {
  nativeBuildInputs = [ pkgs.python3 pkgs.jq pkgs.openssl rugix ];
} ''
  set -euo pipefail
  result=${good}/${boardId}
  cmp ${image}/disk.img "$result/install/disk.img"
  cmp ${bundle}/update.rugixb "$result/update/unsigned.rugixb"
  test ! -e "$result/install/other"
  (cd "$result"; sha256sum -c SHA256SUMS)
  jq -e --arg digest "$(sha256sum ${image}/disk.img | cut -d' ' -f1)" '
    .publishable == false and .boardId == "test-disk" and .board.layoutVersion == 2
    and .imageIdentity.disk_id == "sample-image" and .sourceRevision == null
    and .nixosVersion == "example" and (.lockSha256 | length) == 64
    and (.artifacts | length) == 2 and .artifacts[0].sha256 == $digest
    and .artifacts[0].size == 7 and .artifacts[1].role == "unsigned-update"
  ' "$result/manifest.json" >/dev/null

  cp -r ${bundle} bundle
  chmod -R u+w bundle
  reject() {
    if python3 ${../image/stage-release.py} "$1" ${verification} ${image} bundle \
        "''${3:-${bundle.osComponent}}" bad 2>err; then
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
  for change in '.signed = true' '.signed = 0' '.security_epoch = true'; do
    jq "$change" ${bundle}/metadata.json > bundle/metadata.json
    reject ${spec} "bundle metadata"
  done
  cat ${bundle}/metadata.json > bundle/metadata.json
  jq '.boardId = "../other"' ${spec} > changed.json
  reject changed.json "invalid board ID"
  jq '.installFiles."disk.img" = "unsigned-update"' ${spec} > changed.json
  reject changed.json "invalid install artifact role"
  jq '.installFiles = {"../other": "disk"}' ${spec} > changed.json
  reject changed.json "invalid install filename"
  jq '.installFiles = {}' ${spec} > changed.json
  reject changed.json "missing install set"
  jq '.identityField = "missing"' ${spec} > changed.json
  reject changed.json "missing verified image identity"
  reject ${spec} "unexpected kvmkit-os component" ${other.osComponent}
  echo invalid > bundle/update.rugixb-hash
  reject ${spec} "Rugix bundle hash mismatch"

  # Both replacements leave the expected metadata sidecar in place.
  cp ${other}/update.rugixb* bundle/
  reject ${spec} "bundle differs from verified component and payloads"
  openssl req -x509 -newkey ed25519 -noenc -days 1 -subj /CN=staging-test \
    -keyout "$TMPDIR/test.key" -out "$TMPDIR/test.crt"
  bash ${../updater/sign-bundle.sh} ${bundle}/update.rugixb \
    "$TMPDIR/test.crt" "$TMPDIR/test.key" bundle/update.rugixb
  reject ${spec} "staging only accepts unsigned bundles"
  cp "$result/manifest.json" "$out"
''
