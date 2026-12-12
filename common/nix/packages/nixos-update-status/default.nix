{
  callPackage,
  lib,
  makeWrapper,
  python3,
  runCommand,
  stdenvNoCC,
  # runtime deps
  git,
  nix,
  openssh, # for git+ssh remotes
  systemd, # for detached preview builds
}:

let
  deps = [
    git
    (callPackage ../is-network-unmetered { })
    nix
    openssh
    systemd
  ];

  cli =
    runCommand "nixos-update-status"
      {
        nativeBuildInputs = [
          makeWrapper
          python3.pkgs.flake8
        ];
        passthru = {
          inherit gnomeExtension;
        };
        meta = {
          description = "Shows whether the running NixOS system is up to date with its flake";
          mainProgram = "nixos-update-status";
        };
      }
      ''
        flake8 ${./nixos-update-status.py}

        mkdir -p $out/bin
        {
          echo "#!${python3.interpreter}"
          cat ${./nixos-update-status.py}
        } > $out/bin/nixos-update-status
        chmod +x $out/bin/nixos-update-status

        wrapProgram $out/bin/nixos-update-status \
          --prefix PATH : ${lib.makeBinPath deps} \
          --set NIXOS_UPDATE_STATUS_SELF $out/bin/nixos-update-status
      '';

  gnomeExtension = stdenvNoCC.mkDerivation (finalAttrs: {
    pname = "gnome-shell-extension-nixos-update-status";
    version = "1";
    src = ./gnome-extension;
    passthru.extensionUuid = (lib.importJSON ./gnome-extension/metadata.json).uuid;
    installPhase = ''
      runHook preInstall
      dir=$out/share/gnome-shell/extensions/${finalAttrs.passthru.extensionUuid}
      mkdir -p $dir
      cp -r . $dir
      substituteInPlace $dir/extension.js --replace-fail @cli@ ${lib.getExe cli}
      runHook postInstall
    '';
  });
in
cli
