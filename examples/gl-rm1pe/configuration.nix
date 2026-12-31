{
  networking.hostName = "example-kvm";
  networking.useNetworkd = true;
  networking.useDHCP = true;

  # Supply the public half of your own SSH key before building.
  users.users.root.openssh.authorizedKeys.keyFiles = [ ./operator.pub ];
}
