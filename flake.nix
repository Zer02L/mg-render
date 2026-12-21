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
          runtimeLibs = pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.vulkan-loader
            pkgs.mesa
          ];
        in {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = "mg-render";
            version = "0.4.0";
            src = ./.;
            cargoLock.lockFile = ./Cargo.lock;

            nativeBuildInputs = [
              pkgs.makeWrapper
            ] ++ pkgs.lib.optionals pkgs.stdenv.isLinux [
              pkgs.lld
            ];

            postInstall = ''
              wrapProgram "$out/bin/mg-render" \
                --set-default DISABLE_MANGOHUD 1 \
                --prefix PATH : "${pkgs.lib.makeBinPath [ pkgs.ffmpeg-full ]}" \
                ${pkgs.lib.optionalString pkgs.stdenv.isLinux ''--prefix LD_LIBRARY_PATH : "${pkgs.lib.makeLibraryPath runtimeLibs}:/run/opengl-driver/lib"''}
            '';
          };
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
            ] ++ pkgs.lib.optionals pkgs.stdenv.isLinux [
              pkgs.lld
              pkgs.vulkan-loader
              pkgs.mesa
            ];

            shellHook = pkgs.lib.optionalString pkgs.stdenv.isLinux ''
              export DISABLE_MANGOHUD=1
              export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath [ pkgs.vulkan-loader pkgs.mesa ]}:/run/opengl-driver/lib''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            '';
          };
        });
    };
}
