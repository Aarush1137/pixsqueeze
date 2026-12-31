{
  description = "Batch-compress images fast — never overwrites originals";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = { self, nixpkgs }: let
    systems = [ "x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin" ];
    forAll = nixpkgs.lib.genAttrs systems;
  in {
    packages = forAll (system: let pkgs = nixpkgs.legacyPackages.${system}; in {
      default = pkgs.rustPlatform.buildRustPackage {
        pname = "pixsqueeze"; version = "0.3.0"; src = self;
        cargoLock.lockFile = ./Cargo.lock;
        meta = with pkgs.lib; { description = "Batch-compress images fast — never overwrites originals"; license = licenses.mit; mainProgram = "pixsqueeze"; };
      };
    });
  };
}
