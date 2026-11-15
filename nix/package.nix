{ lib, rustPlatform }:

rustPlatform.buildRustPackage {
  pname = "recon";
  version = (lib.importTOML ../Cargo.toml).package.version;
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../src
      ../templates
      ../static
      ../migrations
      ../tests
    ];
  };
  cargoHash = "sha256-wXHZi8Rbp4wk6ipZY/epOQ+PUbo+J3BcrYw7nlTKYs4=";
  # Config tests and CLI defaults need a writable synthetic HOME in the sandbox.
  preCheck = ''
    export HOME="$TMPDIR/recon-test-home"
    mkdir -p "$HOME"
  '';
  meta = {
    description = "Credit-card review, staging and resumable Monzo reconciliation";
    license = lib.licenses.mit;
    platforms = lib.platforms.linux;
    mainProgram = "recon";
  };
}
