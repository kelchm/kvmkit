# SPDX-License-Identifier: MIT
# Builds Rockchip Media Process Platform (MPP, Apache-2.0) userspace library,
# headers, and pkg-config metadata for Rockchip RV1126B hardware video encoding.

{ lib
, stdenv
, fetchFromGitHub
, cmake
, pkg-config
}:

stdenv.mkDerivation rec {
  pname = "rockchip-mpp";
  version = "0-unstable-2026-9b56348c";

  src = fetchFromGitHub {
    owner = "rockchip-linux";
    repo = "mpp";
    rev = "9b56348cc61393c84662e6d6dd78feae67773a36";
    hash = "sha256-uBi73uahwOQSnyxfaF66bMeoDb9yJfRawE29bqBeRzQ=";
  };

  nativeBuildInputs = [
    cmake
    pkg-config
  ];

  cmakeFlags = [
    "-DCMAKE_BUILD_TYPE=Release"
    "-DRKPLATFORM=ON"
    "-DBUILD_SHARED_LIBS=ON"
    "-DBUILD_TEST=OFF"
  ];

  # Fix doubled prefix in upstream pkg-config templates under Nix GNUInstallDirs.
  postPatch = ''
    for pc in pkgconfig/rockchip_mpp.pc.cmake pkgconfig/rockchip_vpu.pc.cmake; do
      substituteInPlace "$pc" \
        --replace-fail '${"$"}{prefix}/@CMAKE_INSTALL_LIBDIR@' '@CMAKE_INSTALL_FULL_LIBDIR@' \
        --replace-fail '${"$"}{prefix}/@CMAKE_INSTALL_INCLUDEDIR@' '@CMAKE_INSTALL_FULL_INCLUDEDIR@'
    done
  '';

  # Upstream CMakeLists configures version.h inside the source tree.
  preConfigure = ''
    chmod -R u+w .
  '';

  postInstall = ''
    test -f "$out/lib/librockchip_mpp.so"
    test -f "$out/include/rockchip/rk_mpi.h"
    test -f "$out/lib/pkgconfig/rockchip_mpp.pc"
  '';

  meta = with lib; {
    description = "Rockchip Media Process Platform (MPP) userspace library";
    homepage = "https://github.com/rockchip-linux/mpp";
    license = licenses.asl20;
    platforms = [ "aarch64-linux" ];
  };
}
