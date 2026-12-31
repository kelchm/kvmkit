{
  description = "GL-RM1PE appliance";

  inputs.kvmkit.url = "github:kelchm/kvmkit";

  outputs = { kvmkit, ... }:
    let
      appliance = kvmkit.lib.mkBoard {
        boardId = "gl-rm1pe";
        extraModules = [ ./configuration.nix ];
      };
    in
    {
      packages.aarch64-linux.image = appliance.image;
    };
}
