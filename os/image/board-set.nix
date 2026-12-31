# SPDX-License-Identifier: MIT
# Public board metadata, downstream constructors and flake outputs share one key.
{ nixpkgs, mkAppliance, packages, definitions }:

let
  inherit (nixpkgs) lib;
  inherit (lib.attrsets) unionOfDisjoint;
  boards = lib.mapAttrs (id: def:
    let staging = def.staging or null; in
    assert lib.assertMsg (builtins.match "[a-z0-9]+(-[a-z0-9]+)*" id != null)
      "Invalid kvmkit board ID: ${id}";
    assert lib.assertMsg (builtins.all (key:
      builtins.isString (def.${key} or null) && def.${key} != ""
    ) [ "manufacturer" "model" "platform" "bootFormat" "identification" "system" ])
      "Missing or empty hardware metadata for ${id}";
    assert lib.assertMsg (lib.hasSuffix "-linux" def.system && builtins.hasAttr def.system packages)
      "Unknown build system for ${id}: ${def.system}";
    assert lib.assertMsg (builtins.elem (def.supportLevel or null) [ "experimental" "preview" "supported" "deprecated" ])
      "Unknown support level for ${id}";
    assert lib.assertMsg (builtins.isInt (def.layoutVersion or null) && def.layoutVersion > 0)
      "Invalid layout version for ${id}";
    assert lib.assertMsg (!(def ? rootfsSlotMiB) || (import ./slot-size.nix).validMiB def.rootfsSlotMiB)
      "Invalid root filesystem slot size for ${id}";
    assert lib.assertMsg (staging == null || (
      builtins.isAttrs staging && builtins.isString (staging.verificationCheck or null)
      && builtins.isFunction (def.checks.${staging.verificationCheck} or null)
      && builtins.isString (staging.identityField or null) && staging.identityField != ""
      && builtins.isAttrs (staging.installFiles or null) && staging.installFiles != { }
    )) "Missing board verification check, image identity or install files for ${id}";
    {
      inherit (def) manufacturer model platform system supportLevel layoutVersion bootFormat identification;
      stagingCheck = if staging != null then "${id}-release-staging" else null;
    } // lib.optionalAttrs (def ? rootfsSlotMiB) { inherit (def) rootfsSlotMiB; }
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

  # Share target filtering, output naming and collision handling for packages and checks.
  outputsFor = system: base: make:
    lib.foldl' unionOfDisjoint base (lib.mapAttrsToList (boardId: board:
      lib.mapAttrs' (name: value: lib.nameValuePair "${boardId}-${name}" value) (make {
        inherit boardId board;
        def = definitions.${boardId};
        appliance = defaults.${boardId};
      })
    ) (lib.filterAttrs (_: board: board.system == system) boards));
in
# Validate the small data-only registry even for consumers of just one module or template.
# Neither listing the inventory nor selecting a system should run another board’s builder.
builtins.deepSeq boards {
  inherit boards mkBoard defaults;
  modules = lib.mapAttrs' (id: def: lib.nameValuePair "board-${id}" def.module) definitions;
  templates = lib.mapAttrs (id: def: {
    path = def.template;
    description = "Customize a ${boards.${id}.model} image with a NixOS module";
  }) definitions;
  packagesFor = system: outputsFor system packages.${system} ({ def, appliance, ... }:
    unionOfDisjoint ((def.extraPackages or (_: { })) appliance) {
      image = appliance.image;
      bundle = appliance.mkBundle { };
      rootfs = appliance.rootfsImage;
      initramfs = appliance.initramfs;
    }
  );
  checksFor = { system, commonChecks, sourceRevision ? null }:
    outputsFor system commonChecks ({ boardId, board, def, appliance }:
      let
        pkgs = import nixpkgs { inherit system; };
        checks = lib.mapAttrs (_: check: check {
          inherit pkgs nixpkgs appliance;
          packages = packages.${system};
        }) (def.checks or { });
      in
      unionOfDisjoint checks (lib.optionalAttrs (board.stagingCheck != null) {
        release-staging = import ./stage-release.nix {
          inherit pkgs boardId board appliance sourceRevision checks;
          inherit (packages.${system}) rugix;
          inherit (def) staging;
        };
      })
    );
}
