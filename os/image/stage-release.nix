# SPDX-License-Identifier: MIT
# Local rehearsal only. Each board supplies its own install set and verification check.
{ pkgs, rugix, boardId, board, appliance, sourceRevision, staging, checks }:

let
  version = import ../version.nix;
  cfg = appliance.config;
  bundle = appliance.mkBundle { };
  kvm = cfg.services.kvmkit;
  noUserCredentials = pkgs.lib.all (user:
    let inherit (user.openssh) authorizedKeys; in
    authorizedKeys.keys == [ ] && authorizedKeys.keyFiles == [ ]
    && pkgs.lib.all (key: (user.${key} or null) == null) [
      "password" "hashedPassword" "hashedPasswordFile" "initialPassword" "initialHashedPassword"
    ]
  ) (builtins.attrValues cfg.users.users);
  inherit (cfg.kvmkit.appliance) securityEpoch rugixRootCerts;

  spec = pkgs.writeText "${boardId}-staging.json" (builtins.toJSON {
    inherit boardId version sourceRevision securityEpoch;
    board = removeAttrs board [ "stagingCheck" ];
    inherit (staging) installFiles identityField;
    nixosVersion = cfg.system.nixos.version;
    lockSha256 = builtins.hashFile "sha256" ../../flake.lock;
  });
in
assert pkgs.lib.assertMsg (kvm.package.version == version)
  "The staged daemon must use the workspace version";
assert pkgs.lib.assertMsg
  (rugixRootCerts == [ ] && noUserCredentials && kvm.auth.declarativePath == null
    && kvm.tls.keyPath == null && kvm.tls.certPath == null)
  "Staging requires the generic build without update roots, user credentials or site TLS settings";

pkgs.runCommand "kvmkit-${version}-${boardId}-staging" {
  passthru = { inherit spec; };
  nativeBuildInputs = [ pkgs.python3 rugix ];
} ''
  python3 ${./stage-release.py} ${spec} ${checks.${staging.verificationCheck}} \
    ${appliance.image} ${bundle} ${bundle.osComponent} "$out"
''
