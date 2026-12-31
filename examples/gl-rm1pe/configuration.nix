{ lib, ... }:

let
  # One OpenSSH public key. Check its fingerprint before adding it to the flake.
  key = lib.trim (builtins.readFile ./operator.pub);
in
{
  networking.hostName = "example-kvm";
  networking.useNetworkd = true;
  networking.useDHCP = true;

  users.users.root.openssh.authorizedKeys.keys =
    if lib.any (prefix: lib.hasPrefix prefix key) [ "ssh-" "ecdsa-" "sk-" ]
    then [ key ]
    else throw "Supply a single OpenSSH public key in operator.pub";
}
