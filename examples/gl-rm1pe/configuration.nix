{ lib, pkgs, ... }:

let
  key = lib.trim (builtins.readFile ./operator.pub);
  public = lib.any (prefix: lib.hasPrefix prefix key) [ "ssh-" "ecdsa-" "sk-" ];
in
{
  networking.hostName = "example-kvm";
  networking.useNetworkd = true;
  networking.useDHCP = true;

  # Keep just one public key. Let OpenSSH check the encoded key before building the system.
  users.users.root.openssh.authorizedKeys.keys =
    if public && !lib.hasInfix "\n" key
    then [ key ]
    else throw "Supply a single OpenSSH public key in operator.pub";

  system.checks = [
    (pkgs.runCommand "check-operator-public-key" { } ''
      if ! ${pkgs.openssh}/bin/ssh-keygen -l -f ${./operator.pub} >/dev/null; then
        echo "OpenSSH could not read operator.pub as a public key" >&2
        exit 1
      fi
      touch "$out"
    '')
  ];
}
