{
  description = "Dynamic Island for niri and other Wayland compositors";

  inputs.nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      inherit (nixpkgs) lib;
      eachSystem =
        make:
        lib.genAttrs [
          "x86_64-linux"
          "aarch64-linux"
        ] (system: make nixpkgs.legacyPackages.${system});
    in
    {
      nixosModules.default = import ./nix/module.nix { inherit self; };

      packages = eachSystem (pkgs: {
        default = pkgs.callPackage ./nix/package.nix { };
        # A program of its own, so that the island does not need GTK.
        settings = pkgs.callPackage ./nix/settings.nix { };
      });

      devShells = eachSystem (pkgs: {
        default = pkgs.mkShell {
          # Else its build script downloads it for each target folder.
          env = { inherit (self.packages.${pkgs.stdenv.hostPlatform.system}.default) SKIA_BINARIES_URL; };
          inputsFrom = lib.attrValues self.packages.${pkgs.stdenv.hostPlatform.system};
          packages = with pkgs; [
            actionlint
            clippy
            nixfmt-tree
            rust-analyzer
            rustfmt
          ];
        };
      });

      formatter = eachSystem (pkgs: pkgs.nixfmt-tree);

      checks = eachSystem (pkgs: {
        package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        inherit (self.packages.${pkgs.stdenv.hostPlatform.system}) settings;
        # Needs KVM.
        module = import ./nix/test.nix {
          inherit pkgs;
          module = self.nixosModules.default;
        };
      });
    };
}
