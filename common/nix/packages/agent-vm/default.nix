# agent-vm: runs a coding agent in an isolated Cloud Hypervisor microVM.
# See REQUIREMENTS.md and SECURITY.md.
{
  cloud-hypervisor,
  e2fsprogs,
  git,
  lib,
  linuxPackages_latest,
  makeWrapper,
  nixos,
  openssh,
  passt,
  runCommand,
  rustPlatform,
  virtiofsd,
  wl-clipboard,
  xclip,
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
    # The tests of `shares.rs` create Git repositories.
    nativeCheckInputs = [ git ];
    meta.mainProgram = "agent-vm";
  };

  guest =
    (nixos {
      imports = [ ./guest.nix ];
      # The newest kernel, not the LTS one: new virtio and KVM features arrive
      # there first.
      boot.kernelPackages = linuxPackages_latest;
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
  # code.
  ''
    makeWrapper ${lib.getExe unwrapped} $out/bin/agent-vm \
      --set AGENT_VM_GUEST ${guest} \
      --prefix PATH : ${
        lib.makeBinPath [
          cloud-hypervisor
          e2fsprogs
          openssh
          passt
          virtiofsd
        ]
      } \
      --suffix PATH : ${
        # For the clipboard proxy. The host's own come first, as they fit
        # its desktop.
        lib.makeBinPath [
          wl-clipboard
          xclip
        ]
      }
  ''
