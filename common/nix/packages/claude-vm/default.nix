# claude-vm: runs Claude Code in an isolated Cloud Hypervisor microVM.
# See REQUIREMENTS.md and SECURITY.md.
{
  cloud-hypervisor,
  lib,
  makeWrapper,
  nixos,
  openssh,
  passt,
  runCommand,
  rustPlatform,
  virtiofsd,
}:

let
  unwrapped = rustPlatform.buildRustPackage {
    pname = "claude-vm-unwrapped";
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
    meta.mainProgram = "claude-vm";
  };

  guest = (nixos { imports = [ ./guest.nix ]; }).config.system.build.toplevel;
in
runCommand "claude-vm"
  {
    nativeBuildInputs = [ makeWrapper ];
    passthru = { inherit guest unwrapped; };
    meta = {
      description = "Run Claude Code in an isolated Cloud Hypervisor microVM";
      mainProgram = "claude-vm";
      platforms = lib.platforms.linux;
    };
  }
  ''
    makeWrapper ${lib.getExe unwrapped} $out/bin/claude-vm \
      --set CLAUDE_VM_GUEST ${guest} \
      --prefix PATH : ${
        lib.makeBinPath [
          cloud-hypervisor
          openssh
          passt
          virtiofsd
        ]
      }
  ''
