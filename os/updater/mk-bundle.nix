{ lib
, runCommand
, formats
, rugix
}:

{ name ? "kvmkit-update"
, boardId
, rootfsImage
, fitImage ? null
, securityEpoch ? 1
, version ? "0.1.0"
, signCert ? null
, signKey ? null
, intermediateCerts ? [ ]
}:

let
  tomlFormat = formats.toml { };

  payloads =
    [
      {
        filename = "rootfs.verity.img";
        delivery = {
          type = "slot";
          slot = "${boardId}-rootfs";
        };
        block-encoding = {
          hash-algorithm = "sha512-256";
          chunker = "casync-64";
          deduplicate = true;
        };
      }
    ]
    ++ lib.optionals (fitImage != null) [
      {
        filename = "boot.fit";
        delivery = {
          type = "slot";
          slot = "${boardId}-fit";
        };
        block-encoding = {
          hash-algorithm = "sha512-256";
          chunker = "casync-64";
          deduplicate = true;
        };
      }
    ];

  bundleManifest = tomlFormat.generate "rugix-bundle.toml" {
    update-type = "full";
    hash-algorithm = "sha512-256";
    inherit payloads;
  };

  osComponent = tomlFormat.generate "kvmkit-os.toml" {
    id = "kvmkit-os";
    inherit version;
    provides = [
      {
        id = "kvmkit.board";
        value = boardId;
      }
      {
        id = "kvmkit.security-epoch";
        version = "${toString securityEpoch}.0.0";
        value = toString securityEpoch;
      }
    ];
  };

  signed = signCert != null && signKey != null;
  intermediateFlags = lib.concatMapStringsSep " " (c: "--intermediate-cert ${lib.escapeShellArg (toString c)}") intermediateCerts;
in
assert (signCert == null) == (signKey == null);
runCommand "${name}-${boardId}-rugixb" {
  nativeBuildInputs = [ rugix ];
} ''
  set -euo pipefail

  mkdir -p bundle/payloads bundle/components "$out"

  cp ${bundleManifest} bundle/rugix-bundle.toml
  cp ${osComponent} bundle/components/kvmkit-os.toml
  ln -s ${rootfsImage}/rootfs.verity.img bundle/payloads/rootfs.verity.img
  ${lib.optionalString (fitImage != null) ''
    ln -s ${fitImage} bundle/payloads/boot.fit
  ''}

  ${if signed then ''
    rugix-bundler bundle bundle ./unsigned.rugixb
    rugix-bundler signatures sign ${intermediateFlags} \
      ./unsigned.rugixb \
      ${lib.escapeShellArg (toString signCert)} \
      ${lib.escapeShellArg (toString signKey)} \
      "$out/update.rugixb"
  '' else ''
    rugix-bundler bundle bundle "$out/update.rugixb"
  ''}

  rugix-bundler hash "$out/update.rugixb" > "$out/bundle-hash.txt"
  cat > "$out/metadata.json" <<EOF
{"board_id":${builtins.toJSON boardId},"version":${builtins.toJSON version},"security_epoch":${toString securityEpoch},"signed":${if signed then "true" else "false"}}
EOF
''
