# agent-vm: runs a coding agent in an isolated Cloud Hypervisor microVM.
# See REQUIREMENTS.md and SECURITY.md.
{
  bash,
  bubblewrap,
  cloud-hypervisor,
  coreutils,
  iproute2,
  lib,
  makeWrapper,
  nixos,
  openssh,
  passt,
  runCommand,
  rustPlatform,
  util-linux,
  virtiofsd,
}:

let
  unwrapped = rustPlatform.buildRustPackage {
    pname = "agent-vm-unwrapped";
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
    meta.mainProgram = "agent-vm";
  };

  guest =
    (nixos {
      imports = [ ./guest.nix ];
      # For `host-vm` in the guest.
      _module.args.agentVm = unwrapped;
    }).config.system.build.toplevel;
in
runCommand "agent-vm"
  {
    nativeBuildInputs = [ makeWrapper ];
    passthru = { inherit guest unwrapped; };
    meta = {
      description = "Run a coding agent in an isolated Cloud Hypervisor microVM";
      mainProgram = "agent-vm";
      platforms = lib.platforms.linux;
    };
  }
  # The wrapper adds the guest, so that guest changes don't rebuild the Rust
  # code, and the guest can contain the unwrapped binary for `host-vm`.
  ''
    makeWrapper ${lib.getExe unwrapped} $out/bin/agent-vm \
      --set AGENT_VM_GUEST ${guest} \
      --prefix PATH : ${
        lib.makeBinPath [
          bubblewrap
          cloud-hypervisor
          openssh
          passt
          virtiofsd
          # For the private network of `host-vm`.
          bash
          coreutils
          iproute2
          util-linux
        ]
      }
  ''
