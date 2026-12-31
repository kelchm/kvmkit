# SPDX-License-Identifier: MIT
{ pkgs, mkBoardSet, project }:

let
  inherit (project.lib) boards mkBoard mkGlRm1pe;
  arm = project.packages.aarch64-linux;
  mkRootfs = pkgs.callPackage ../verity/mk-erofs-verity.nix { };
  mkInitramfs = pkgs.callPackage ../initramfs/mk-initramfs.nix { };
  real = import ../../boards/registry.nix;
  wrongLayout = attrs: failed (mkBoardSet {
    gl-rm1pe = real.gl-rm1pe // attrs;
  }).defaults.gl-rm1pe;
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
    staging = null;
    checks.verify = { appliance, ... }: appliance.rootfsImage;
    module = { fixture = true; };
    template = ./.;
    builder = { boardId, board, packages, module, ... }: { extraModules }: {
      config = {
        kvmkit.appliance.boardId = boardId;
        services.kvmkit.boardId = boardId;
      };
      image = packages.kvmkit-daemon.system;
      inherit module;
      rootfsImage = boardId;
      initramfs = null;
      mkBundle = _: board.layoutVersion;
    };
  };
  sample = mkBoardSet (real // { test-pc = fixture; });
  exampleStaging = {
    verificationCheck = "verify";
    identityField = "disk_id";
    installFiles."system.img" = "disk";
  };
  x86Checks = commonChecks: sample.checksFor { inherit commonChecks; system = "x86_64-linux"; };
  lazy = mkBoardSet { test = fixture // { builder = throw "unselected board evaluated"; }; };
  bad = mkBoardSet { "bad/name" = fixture; };
  withExtra = name: fixture // { extraPackages = _: { ${name} = null; }; };
  x86 = defs: (mkBoardSet defs).packagesFor "x86_64-linux";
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
assert failed bad.boards."bad/name";
assert boards.gl-rm1pe.layoutVersion == 1 && boards.gl-rm1pe.rootfsSlotMiB == 512;
assert arm.gl-rm1pe-rootfs.maxBytes == 536870912;
assert wrongLayout { rootfsSlotMiB = 384; };
assert wrongLayout { layoutVersion = 2; };
assert builtins.all (rootfsSlotMiB:
  invalid { inherit rootfsSlotMiB; } && failed (project.lib.mkAppliance { inherit rootfsSlotMiB; })
) [ 0 (-1) 1.5 "512" null 4398046511104 ];
assert builtins.all (maxBytes:
  failed (mkRootfs { inherit maxBytes; toplevel = null; })
  && failed (mkInitramfs { rootfsImage = { inherit maxBytes; }; })
) [ 0 (-4096) 4096.5 "4096" null 536870913 4611686018427387904 ];
assert failed (mkInitramfs { rootfsImage = { }; });
assert (project.lib.mkAppliance { rootfsSlotMiB = 640; }).rootfsImage.maxBytes == 671088640;
assert arm.gl-rm1pe-image.drvPath == (mkGlRm1pe { }).image.drvPath;
assert byId.config.networking.hostName == "sample-console";
assert byId.image.drvPath == legacy.image.drvPath;
assert byId.image.drvPath != arm.gl-rm1pe-image.drvPath;
assert failed (mkBoard { boardId = "missing-board"; });
assert badSite { kvmkit.appliance.boardId = "other"; };
assert badSite { services.kvmkit.boardId = "other"; };
assert failed (bad.mkBoard { boardId = "bad/name"; }).rootfsImage;
assert failed bad.modules."board-bad/name";
assert failed bad.templates."bad/name".path;
assert invalid { model = ""; };
assert invalid { platform = 123; };
assert invalid { layoutVersion = 0; };
assert invalid { supportLevel = "arbitrary"; };
assert invalid { system = "aarch64-darwin"; };
assert failed (x86 { test = withExtra "image"; }).test-image;
assert failed (x86 { test = withExtra "pc-image"; test-pc = fixture; }).test-pc-image;
assert failed (x86 { kvmkit = withExtra "daemon"; }).kvmkit-daemon;
assert lazy.boards.test.model == "Test PC";
assert !(lazy.packagesFor "aarch64-linux" ? test-image);
assert sample.defaults.test-pc.module == fixture.module;
assert (sample.packagesFor "x86_64-linux").test-pc-image == "x86_64-linux";
assert (sample.packagesFor "x86_64-linux").test-pc-bundle == 2;
assert !(sample.packagesFor "x86_64-linux" ? test-pc-fit);
assert !(sample.packagesFor "aarch64-linux" ? test-pc-image);
assert !(sample.packagesFor "x86_64-linux" ? gl-rm1pe-image);
assert (x86Checks { }).test-pc-verify == "test-pc";
assert !(x86Checks { } ? gl-rm1pe-fit-verify);
assert failed (x86Checks { test-pc-verify = null; }).test-pc-verify;
assert sample.boards.test-pc.stagingCheck == null;
assert !(x86Checks { } ? test-pc-release-staging);
assert invalid { staging = true; };
assert invalid { staging = exampleStaging // { installFiles = { }; }; };
assert invalid { staging = exampleStaging // { identityField = ""; }; };
assert invalid { staging = exampleStaging // { verificationCheck = "gl-rm1pe-fit-verify"; }; };
assert (mkBoardSet { test = fixture // { staging = exampleStaging; }; }).boards.test.stagingCheck
  == "test-release-staging";
assert boards.gl-rm1pe.stagingCheck == "gl-rm1pe-release-staging";
assert project.checks.aarch64-linux ? gl-rm1pe-release-staging;
assert !(project.checks.x86_64-linux ? gl-rm1pe-release-staging);
assert !(boards ? test-pc);
pkgs.writeText "kvmkit-boards.json" (builtins.toJSON boards)
