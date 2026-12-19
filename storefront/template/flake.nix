{
  description = "The shop's development shell: the Rust toolchain and what `make dev` needs";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";
    rust-overlay.url = "github:oxalica/rust-overlay";
    flake-utils.url  = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, rust-overlay, flake-utils, ... }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        overlays = [ (import rust-overlay) ];
        pkgs = import nixpkgs {
          inherit system overlays;
        };
      in
      {
        devShells.default = with pkgs; mkShell {
          buildInputs = [
            gcc
            gnumake
            pkg-config
            sqlite # to look into the shop's copy of the catalogue (`STORE_DB`)
            # The version the `Dockerfile` and the workflow name: the store's
            # full-text search does not compile on 1.100 yet. Raise the three
            # together.
            (rust-bin.stable."1.99.0".default.override {
              extensions = [ "rust-src" "rust-analyzer" ];
            })
          ];
          shellHook = ''
            # Link with the LLD that already ships inside the Rust toolchain, so no
            # extra package is needed. Deliberately not in .cargo/config.toml: a
            # build outside this shell has no lld on PATH and would fail to link.
            # An existing RUSTFLAGS wins.
            if [ "$(uname -s)" = "Linux" ] && [ -z "''${RUSTFLAGS:-}" ]; then
              _lld_dir="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/gcc-ld"
              if [ -x "$_lld_dir/ld.lld" ]; then
                export RUSTFLAGS="-C link-arg=-B$_lld_dir -C link-arg=-fuse-ld=lld"
              fi
              unset _lld_dir
            fi
          '';
        };
      }
    );
}
