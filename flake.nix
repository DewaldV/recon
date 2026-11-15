{
  description = "Recon credit-card reconciliation service";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      packages = forAllSystems (system: {
        default = self.packages.${system}.recon;
        recon = nixpkgs.legacyPackages.${system}.callPackage ./nix/package.nix { };
      });
      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.recon}/bin/recon";
          meta.description = "Recon reconciliation service";
        };
      });
      nixosModules.default = import ./nix/module.nix;
      checks = forAllSystems (system: {
        package = self.packages.${system}.recon;
        service = import ./nix/service-test.nix {
          pkgs = nixpkgs.legacyPackages.${system};
          module = self.nixosModules.default;
        };
      });
    };
}
