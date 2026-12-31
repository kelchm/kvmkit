# SPDX-License-Identifier: MIT
# Public board metadata, downstream constructors and flake outputs share one key.
{ nixpkgs, mkAppliance, packages, definitions }:

let
  inherit (nixpkgs) lib;
  boards = lib.mapAttrs (id: def:
    assert lib.assertMsg (builtins.match "[a-z0-9]+(-[a-z0-9]+)*" id != null)
      "Invalid kvmkit board ID: ${id}";
    assert lib.assertMsg (lib.hasSuffix "-linux" def.system && builtins.hasAttr def.system packages)
      "Unknown build system for ${id}: ${def.system}";
    assert lib.assertMsg (builtins.elem def.supportLevel [ "experimental" "preview" "supported" "deprecated" ])
      "Unknown support level for ${id}";
    assert lib.assertMsg (builtins.isInt def.layoutVersion && def.layoutVersion > 0)
      "Invalid layout version for ${id}";
    {
      inherit (def) manufacturer model platform system supportLevel layoutVersion bootFormat identification;
    }
  ) definitions;

  mkBoard = { boardId, extraModules ? [ ] }:
    let
      def = definitions.${boardId} or (throw "Unknown kvmkit board: ${boardId}");
      board = boards.${boardId};
      build = def.builder {
        inherit nixpkgs mkAppliance boardId board;
        inherit (def) module;
        packages = packages.${board.system};
      };
      result = build { inherit extraModules; };
    in
    assert lib.assertMsg
      (result.config.kvmkit.appliance.boardId == boardId && result.config.services.kvmkit.boardId == boardId)
      "The OS and daemon must both use board ID ${boardId}. Use networking.hostName for the site name.";
    result;

  defaults = lib.mapAttrs (boardId: _: mkBoard { inherit boardId; }) boards;
in
{
  inherit boards mkBoard defaults;
  modules = lib.mapAttrs' (id: def: lib.nameValuePair "board-${id}" def.module) definitions;
  templates = lib.mapAttrs (id: def: {
    path = def.template;
    description = "Customize a ${boards.${id}.model} image with a NixOS module";
  }) definitions;
  packagesFor = system:
    lib.concatMapAttrs (id: _:
      let
        appliance = defaults.${id};
        extra = definitions.${id}.extraPackages or (_: { });
        outputs = extra appliance // {
          image = appliance.image;
          bundle = appliance.mkBundle { };
          rootfs = appliance.rootfsImage;
          initramfs = appliance.initramfs;
        };
      in
      lib.mapAttrs' (name: value: lib.nameValuePair "${id}-${name}" value) outputs
    ) (lib.filterAttrs (_: board: board.system == system) boards);
}
