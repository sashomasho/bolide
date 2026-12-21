{
  description = "Bolide, a notmuch mail client";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # The exact Rust in rust-toolchain.toml (gpui needs a newer one than
    # nixpkgs may have).
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, rust-overlay }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system:
        f (import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        }));
      toolchain = pkgs: pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
    in {
      # `nix build` / `nix run`: see package.nix.
      # `.#x11` adds X11 support (Wayland-only by default).
      packages = forAll (pkgs: rec {
        default = pkgs.callPackage ./package.nix {
          rustPlatform = pkgs.makeRustPlatform {
            cargo = toolchain pkgs;
            rustc = toolchain pkgs;
          };
        };
        x11 = default.override { withX11 = true; };
      });

      # For other flakes: `nixpkgs.overlays = [ bolide.overlays.default ]`,
      # then `pkgs.bolide`.
      overlays.default = final: prev: {
        bolide = self.packages.${final.stdenv.hostPlatform.system}.default;
      };

      # `nix develop`: the same environment as shell.nix.
      devShells = forAll (pkgs: {
        default = import ./shell.nix { inherit pkgs; };
      });
    };
}
