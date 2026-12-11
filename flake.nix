{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
      crane,
      ...
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-darwin"
      ];
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f {
            pkgs = import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            };
          }
        );
      mkCrane =
        pkgs:
        let
          craneLib = (crane.mkLib pkgs).overrideToolchain (
            p: p.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml
          );
          commonArgs = {
            # Cargo sources plus every file under crates/: crates embed SQL migrations and read test
            # fixtures (docs/adr/0003, docs/architecture.md §8).
            src = pkgs.lib.cleanSourceWith {
              src = ./.;
              name = "source";
              filter =
                path: type:
                craneLib.filterCargoSources path type || pkgs.lib.hasPrefix (toString ./crates) path;
            };
            strictDeps = true;
            pname = "pult";
            cargoExtraArgs = "--locked -p pult-cli";
            # `checks.test` runs the test suite; the package build doesn't repeat it.
            doCheck = false;
          };
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;
        in
        {
          inherit craneLib commonArgs cargoArtifacts;
          pult = craneLib.buildPackage (commonArgs // { inherit cargoArtifacts; });
        };
    in
    {
      packages = forAllSystems (
        { pkgs }:
        let
          inherit (mkCrane pkgs) pult;
        in
        {
          inherit pult;
          default = pult;
        }
      );

      # CI (nix-ci's ci.yaml) builds `checks.<system>` as one set.
      checks = forAllSystems (
        { pkgs }:
        let
          inherit (pkgs.stdenv.hostPlatform) system;
          inherit (mkCrane pkgs) craneLib commonArgs cargoArtifacts;
          workspaceArgs = commonArgs // {
            inherit cargoArtifacts;
            cargoExtraArgs = "--locked --workspace";
          };
        in
        {
          build = self.packages.${system}.default;
          devShell = self.devShells.${system}.default;
          fmt = craneLib.cargoFmt { inherit (commonArgs) src pname; };
          clippy = craneLib.cargoClippy (
            workspaceArgs // { cargoClippyExtraArgs = "--all-targets -- -D warnings"; }
          );
          test = craneLib.cargoTest (
            workspaceArgs
            // {
              doCheck = true;
              # The pty test of `pult inbox` runs the binary under `script`.
              nativeCheckInputs = [ pkgs.util-linux ];
              cargoTestExtraArgs = "--all-targets --no-fail-fast";
            }
          );
        }
      );

      devShells = forAllSystems (
        { pkgs }:
        {
          default = pkgs.mkShell {
            nativeBuildInputs = [
              (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml)
              pkgs.cargo-deny
            ];
          };
        }
      );
    };
}
