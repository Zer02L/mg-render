{
  description = "mg-render — headless cross-platform 3D motion-guide renderer (wgpu + Luau)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      supportedSystems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
    in {
      packages = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          runtimeLibs = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
            pkgs.vulkan-loader
            pkgs.mesa
          ];
        in {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = "mg-render";
            version = "1.0.0";
            src = ./.;
            cargoLock.lockFile = ./Cargo.lock;

            DISABLE_MANGOHUD = "1";
            # Strip -fuse-ld=lld while keeping Nix's offline vendor config in .cargo/config.toml,
            # so Nix's ld-wrapper links and embeds RUNPATH for libstdc++.so.6 (vendored Luau).
            postPatch = ''
              sed -i '/-fuse-ld=lld/d' .cargo/config.toml
            '';

            nativeBuildInputs = [
              pkgs.makeWrapper
            ];

            nativeCheckInputs = [
              pkgs.ffmpeg-full
            ];

            postInstall = ''
              wrapProgram "$out/bin/mg-render" \
                --set-default DISABLE_MANGOHUD 1 \
                --prefix PATH : "${pkgs.lib.makeBinPath [ pkgs.ffmpeg-full ]}" \
                ${pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''--prefix LD_LIBRARY_PATH : "${pkgs.lib.makeLibraryPath runtimeLibs}:/run/opengl-driver/lib"''}
            '';
          };
        });

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/mg-render";
          meta.description = "Headless cross-platform 3D motion-guide renderer (wgpu + Luau)";
        };
      });

      checks = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          pkg = self.packages.${system}.default;
        in {
          package = pkg;
          smoke = pkgs.runCommand "mg-render-smoke" { } ''
            set -euo pipefail
            export HOME="$TMPDIR"
            VER="$("${pkg}/bin/mg-render" --version)"
            echo "$VER"
            grep -q "1.0.0" <<<"$VER"
            "${pkg}/bin/mg-render" doctor --json
            "${pkg}/bin/mg-render" validate "${./examples/starter.luau}" --json
            "${pkg}/bin/mg-render" validate --shader "${./examples/shaders/grade.wgsl}" --json
            "${pkg}/bin/mg-render" render "${./examples/starter.luau}" --cpu-raster --still 0 --out "$TMPDIR/frame.png" --json
            test -s "$TMPDIR/frame.png"
            touch "$out"
          '';
        });

      devShells = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = pkgs.mkShell {
            packages = [
              pkgs.rustc
              pkgs.cargo
              pkgs.ffmpeg-full
            ] ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
              pkgs.lld
              pkgs.vulkan-loader
              pkgs.mesa
            ];

            shellHook = pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
              export DISABLE_MANGOHUD=1
              export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath [ pkgs.vulkan-loader pkgs.mesa ]}:/run/opengl-driver/lib''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            '';
          };
        });
    };
}
