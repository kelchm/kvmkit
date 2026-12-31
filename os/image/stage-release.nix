# SPDX-License-Identifier: MIT
# Local rehearsal only. Each board supplies its own install set and verification check.
{ pkgs, rugix, boardId, board, appliance, sourceRevision, staging }:

let
  version = import ../version.nix;
  cfg = appliance.config;
  inherit (cfg.users.users.root.openssh) authorizedKeys;
  inherit (cfg.kvmkit.appliance) securityEpoch rugixRootCerts;

  spec = pkgs.writeText "${boardId}-staging.json" (builtins.toJSON {
    inherit boardId board version sourceRevision securityEpoch;
    inherit (staging) installFiles identityField;
    nixosVersion = cfg.system.nixos.version;
    lockSha256 = builtins.hashFile "sha256" ../../flake.lock;
  });
in
assert pkgs.lib.assertMsg (cfg.services.kvmkit.package.version == version)
  "The staged daemon must use the workspace version";
assert pkgs.lib.assertMsg
  (rugixRootCerts == [ ] && authorizedKeys.keys == [ ] && authorizedKeys.keyFiles == [ ])
  "Staging requires the generic build without update roots or operator keys";

pkgs.runCommand "kvmkit-${version}-${boardId}-staging" {
  nativeBuildInputs = [ pkgs.python3 rugix ];
} ''
  python3 ${./stage-release.py} ${spec} ${staging.verification} \
    ${appliance.image} ${appliance.mkBundle { }} "$out"
''
