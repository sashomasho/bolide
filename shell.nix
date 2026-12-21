{ pkgs ? import <nixpkgs> {} }:

let
  runtimeLibs = with pkgs; [
    vulkan-loader
    libxkbcommon
    wayland
    fontconfig
    freetype
    notmuch
    openssl
    cacert
    # For `--features x11`.
    libxcb
  ];
in
pkgs.mkShell {
  nativeBuildInputs = with pkgs; [
    pkg-config
    cmake
    clang
  ];

  buildInputs = runtimeLibs;

  shellHook = ''
    export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath runtimeLibs}:''${LD_LIBRARY_PATH:-}"
    export SSL_CERT_FILE="''${SSL_CERT_FILE:-${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt}"
  '';
}
