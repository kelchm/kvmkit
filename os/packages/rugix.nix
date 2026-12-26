{ lib
, stdenvNoCC
, fetchurl
, gnutar
, libiconv ? null
, darwin ? null
}:

let
  version = "1.5.1";

  sources = {
    aarch64-linux = {
      url = "https://github.com/rugix/rugix/releases/download/v${version}/binaries-aarch64-unknown-linux-musl.tar";
      hash = "sha256-h1nI8NJ2Z9Mbb3uqaAFInIgYXNFQonyTvtvvMRQg9+A=";
    };
    x86_64-linux = {
      url = "https://github.com/rugix/rugix/releases/download/v${version}/binaries-x86_64-unknown-linux-musl.tar";
      hash = "sha256-paTYuC4k9Czv9GRdfSth5Z5oC3NrbSv8yVCoGCE1fUA=";
    };
    aarch64-darwin = {
      url = "https://github.com/rugix/rugix/releases/download/v${version}/binaries-aarch64-apple-darwin.tar";
      hash = "sha256-wIkIjR3aJDXBTgdGnR8x93PmAgb8oYoAD5WD1AoRUO4=";
    };
  };

  system = stdenvNoCC.hostPlatform.system;
  source = sources.${system} or (throw "Unsupported system for rugix ${version}: ${system}");
in
stdenvNoCC.mkDerivation {
  pname = "rugix";
  inherit version;

  src = fetchurl {
    inherit (source) url hash;
  };

  dontUnpack = true;
  dontConfigure = true;
  dontBuild = true;

  nativeBuildInputs =
    [ gnutar ]
    ++ lib.optionals stdenvNoCC.hostPlatform.isDarwin [
      darwin.cctools
      darwin.autoSignDarwinBinariesHook
    ];

  installPhase = ''
    runHook preInstall

    mkdir -p work "$out/bin"
    tar -xf "$src" -C work

    for bin in rugix-ctrl rugix-bundler rugix-util; do
      if [ -f "work/$bin" ]; then
        install -m 0755 "work/$bin" "$out/bin/$bin"
      fi
    done

    ${lib.optionalString (stdenvNoCC.hostPlatform.isDarwin && libiconv != null) ''
      for bin in "$out/bin/"*; do
        old_iconv=$(otool -L "$bin" | awk '/libiconv\.2\.dylib/ { print $1; exit }')
        if [ -n "$old_iconv" ] && [ "$old_iconv" != "${libiconv}/lib/libiconv.2.dylib" ]; then
          install_name_tool -change "$old_iconv" "${libiconv}/lib/libiconv.2.dylib" "$bin"
        fi
      done
    ''}

    runHook postInstall
  '';

  meta = with lib; {
    description = "Rugix A/B update controller and bundle tooling (userspace-only)";
    homepage = "https://github.com/rugix/rugix";
    license = with licenses; [ mit asl20 ];
    platforms = builtins.attrNames sources;
    mainProgram = if stdenvNoCC.hostPlatform.isLinux then "rugix-ctrl" else "rugix-bundler";
  };
}
