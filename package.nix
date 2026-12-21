# Bolide as a Nix package: `nix build` -> result/bin/bolide, with its desktop
# entry and hicolor icons (from assets/). Wayland only unless `withX11`
# (the `x11` Cargo feature): `nix build .#x11`, or `.override { withX11 = true; }`.
{
  lib,
  rustPlatform,
  pkg-config,
  cmake,
  python3,
  vulkan-loader,
  libxkbcommon,
  wayland,
  fontconfig,
  freetype,
  notmuch,
  openssl,
  aws-lc,
  libxcb,
  withX11 ? false,
}:

rustPlatform.buildRustPackage {
  pname = "bolide";
  version = "0.1.0";

  # Tracked files only (a flake copies what git knows): no target/.
  src = ./.;

  cargoLock.lockFile = ./Cargo.lock;

  buildFeatures = lib.optional withX11 "x11";

  nativeBuildInputs = [
    pkg-config
    cmake
    # stylo (Blitz's CSS engine) generates its style code with Python.
    python3
    rustPlatform.bindgenHook
  ];

  buildInputs = [
    libxkbcommon
    wayland
    fontconfig
    freetype
    notmuch
    openssl
    # rustls' crypto (aws-lc-sys): nixpkgs has it link the system library.
    aws-lc
  ]
  # X11 links libxcb and libxkbcommon-x11 (in libxkbcommon).
  ++ lib.optional withX11 libxcb;

  # GPUI opens Vulkan, Wayland and xkbcommon at run time (dlopen), so they
  # go on the binary's RUNPATH; Vulkan finds the GPU driver itself
  # (/run/opengl-driver on NixOS).
  postFixup = ''
    patchelf --add-rpath ${
      lib.makeLibraryPath [
        vulkan-loader
        wayland
        libxkbcommon
      ]
    } "$out/bin/bolide"
  '';

  # What launchers and bars look up by the window's app id (`bolide`).
  postInstall = ''
    install -Dm644 assets/bolide.desktop "$out/share/applications/bolide.desktop"
    for f in assets/icons/hicolor/*/apps/bolide.*; do
      install -Dm644 "$f" "$out/share/icons/''${f#assets/icons/}"
    done
  '';

  # The release profile is LTO: tests would build everything a second time.
  # They run in the dev shell (`cargo test`).
  doCheck = false;

  meta = {
    description = "Keyboard-driven notmuch mail client (Astroid-inspired), native Wayland via GPUI";
    license = lib.licenses.gpl3Plus;
    mainProgram = "bolide";
    platforms = lib.platforms.linux;
  };
}
