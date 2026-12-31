{
  description = "A task manager on Ctrl+Alt+Delete that opens however busy the computer is";

  inputs.nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      inherit (nixpkgs) lib;
      eachSystem =
        make:
        lib.genAttrs [ "x86_64-linux" "aarch64-linux" ] (system: make nixpkgs.legacyPackages.${system});
      tests =
        pkgs:
        import ./nix/tests {
          inherit pkgs;
          module = self.nixosModules.default;
        };
    in
    {
      nixosModules.default = import ./nix/module.nix { inherit self; };

      # For niri: `spawn "socket:task-window"` opens the window without starting a program.
      lib.niriPatch = ./nix/niri-wake-socket.patch;

      packages = eachSystem (pkgs: {
        default = pkgs.callPackage ./nix/package.nix { };
        # Needs nothing of the system, for the releases.
        static = pkgs.pkgsStatic.callPackage ./nix/package.nix { inherit (pkgs) noto-fonts; };
        screenshot =
          pkgs.runCommand "task-window-screenshot" { nativeBuildInputs = [ pkgs.imagemagick ]; }
            ''
              magick ${(tests pkgs).screenshot}/window.png -gravity center -crop 1080x780+0+0 +repage \
                \( -size 1080x780 xc:black -fill white -draw 'roundrectangle 0,0 1079,779 28,28' \) \
                -alpha off -compose CopyOpacity -composite "$out"
            '';
      });

      devShells = eachSystem (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.stdenv.hostPlatform.system}.default ];
          packages = with pkgs; [
            actionlint
            cargo
            clippy
            nixfmt-tree
            rust-analyzer
            rustc
            rustfmt
          ];
          inherit (self.packages.${pkgs.stdenv.hostPlatform.system}.default) FONT;
          RUST_SRC_PATH = pkgs.rustPlatform.rustLibSrc;
        };
      });

      formatter = eachSystem (pkgs: pkgs.nixfmt-tree);

      checks = eachSystem (
        pkgs:
        removeAttrs (tests pkgs) [ "screenshot" ]
        // {
          # With the unit tests.
          package = self.packages.${pkgs.stdenv.hostPlatform.system}.default.overrideAttrs {
            doCheck = true;
          };
          niri-patch = pkgs.runCommand "niri-patch" { } ''
            cp -r ${pkgs.niri.src} source
            chmod -R u+w source
            patch -d source -p1 < ${self.lib.niriPatch}
            touch "$out"
          '';
        }
      );
    };
}
