# claude-vm: runs Claude Code in an isolated Cloud Hypervisor microVM.
{
  lib,
  rustPlatform,
}:

rustPlatform.buildRustPackage {
  pname = "claude-vm";
  version = (lib.importTOML ./Cargo.toml).package.version;
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.lock
      ./Cargo.toml
      ./src
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;
  meta = {
    description = "Run Claude Code in an isolated Cloud Hypervisor microVM";
    mainProgram = "claude-vm";
    platforms = lib.platforms.linux;
  };
}
