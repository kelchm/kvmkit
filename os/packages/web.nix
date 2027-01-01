{ lib
, stdenv
, nodejs_26
, pnpm
, fetchPnpmDeps
, pnpmConfigHook
}:

let
  fs = lib.fileset;
  webSrc = fs.toSource {
    root = ../../web;
    fileset = fs.unions [
      ../../web/package.json
      ../../web/pnpm-lock.yaml
      ../../web/index.html
      ../../web/svelte.config.js
      ../../web/tsconfig.json
      ../../web/vite.config.ts
      ../../web/console.svg
      ../../web/src
    ];
  };
in
stdenv.mkDerivation (finalAttrs: {
  pname = "kvmkit-web";
  version = import ../version.nix;

  src = webSrc;

  pnpmDeps = fetchPnpmDeps {
    inherit (finalAttrs) pname version src;
    inherit pnpm;
    fetcherVersion = 5;
    hash = "sha256-VdSUMCiyZdMM3ud4g6VB7TafCdEgND6XVi4ft3ic8FI=";
    env = {
      npm_config_manage_package_manager_versions = "false";
      pnpm_config_manage_package_manager_versions = "false";
      pnpm_config_pm_on_fail = "ignore";
    };
  };

  nativeBuildInputs = [
    nodejs_26
    pnpm
    pnpmConfigHook
  ];

  env = {
    npm_config_manage_package_manager_versions = "false";
    pnpm_config_manage_package_manager_versions = "false";
    pnpm_config_pm_on_fail = "ignore";
  };

  buildPhase = ''
    runHook preBuild
    pnpm run build
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    mkdir -p "$out"
    cp -r dist/. "$out/"
    runHook postInstall
  '';

  meta = with lib; {
    description = "kvmkit Svelte 5 web console production bundle";
    license = licenses.mit;
  };
})
