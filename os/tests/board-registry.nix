# SPDX-License-Identifier: MIT
{ pkgs, mkBoardSet, project }:

let
  inherit (project.lib) boards mkBoard mkGlRm1pe;
  arm = project.packages.aarch64-linux;
  example = { networking.hostName = "sample-console"; };
  byId = mkBoard { boardId = "gl-rm1pe"; extraModules = [ example ]; };
  legacy = mkGlRm1pe { extraModules = [ example ]; };

  # Exercise dispatch without exporting an invented board or needing a second kernel.
  fixture = {
    manufacturer = "Example";
    model = "Test PC";
    platform = "example";
    system = "x86_64-linux";
    supportLevel = "experimental";
    bootFormat = "example";
    identification = "manual";
    layoutVersion = 2;
    module = { };
    template = ./.;
    builder = { boardId, board, ... }: { extraModules }: {
      config = {
        kvmkit.appliance.boardId = boardId;
        services.kvmkit.boardId = boardId;
      };
      image = board.system;
      rootfsImage = boardId;
      initramfs = null;
      mkBundle = _: board.layoutVersion;
    };
  };
  sample = mkBoardSet ((import ../../boards/registry.nix) // { test-pc = fixture; });
  failed = value: !(builtins.tryEval value).success;
  invalid = attrs: failed (mkBoardSet { test = fixture // attrs; }).boards.test;
  badSite = settings: failed (mkBoard {
    boardId = "gl-rm1pe";
    extraModules = [ settings ];
  });
in
assert builtins.fromJSON (builtins.toJSON boards) == boards;
assert project.nixosModules.board-gl-rm1pe == ../../boards/gl-rm1pe/board.nix;
assert project.templates.gl-rm1pe.path == ../../examples/gl-rm1pe;
assert failed (mkBoardSet { "bad/name" = fixture; }).boards."bad/name";
assert arm.gl-rm1pe-image.drvPath == (mkGlRm1pe { }).image.drvPath;
assert byId.config.networking.hostName == "sample-console";
assert byId.image.drvPath == legacy.image.drvPath;
assert byId.image.drvPath != arm.gl-rm1pe-image.drvPath;
assert failed (mkBoard { boardId = "missing-board"; });
assert badSite { kvmkit.appliance.boardId = "other"; };
assert badSite { services.kvmkit.boardId = "other"; };
assert invalid { layoutVersion = 0; };
assert invalid { supportLevel = "arbitrary"; };
assert invalid { system = "aarch64-darwin"; };
assert (sample.packagesFor "x86_64-linux").test-pc-image == "x86_64-linux";
assert (sample.packagesFor "x86_64-linux").test-pc-bundle == 2;
assert !(sample.packagesFor "x86_64-linux" ? test-pc-fit);
assert !(sample.packagesFor "aarch64-linux" ? test-pc-image);
assert !(sample.packagesFor "x86_64-linux" ? gl-rm1pe-image);
assert !(boards ? test-pc);
pkgs.writeText "kvmkit-boards.json" (builtins.toJSON boards)
