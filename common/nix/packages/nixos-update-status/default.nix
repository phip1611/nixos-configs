{
  callPackage,
  gnome-console,
  gnome-shell,
  lib,
  makeWrapper,
  python3,
  ruff,
  runCommand,
  stdenvNoCC,
  # runtime deps
  dix,
  git,
  nix, # for `dix`, if it can't read the Nix database
  openssh, # for git+ssh remotes
}:

let
  deps = [
    dix
    git
    (callPackage ../is-network-unmetered { })
    nix
    openssh
  ];

  cli =
    runCommand "nixos-update-status"
      {
        nativeBuildInputs = [
          makeWrapper
          ruff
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
        ruff format --no-cache --check --config ${./ruff.toml} \
          ${./nixos-update-status.py}
        ruff check --no-cache --config ${./ruff.toml} \
          ${./nixos-update-status.py}

        mkdir -p $out/bin
        {
          echo "#!${python3.interpreter}"
          cat ${./nixos-update-status.py}
        } > $out/bin/nixos-update-status
        chmod +x $out/bin/nixos-update-status

        wrapProgram $out/bin/nixos-update-status \
          --prefix PATH : ${lib.makeBinPath deps}
      '';

  metadata = lib.importJSON ./gnome-extension/metadata.json;
  # GNOME Shell only loads an extension that lists its major version, and
  # the source lists the minimum. As the extension is built with the same
  # nixpkgs as GNOME Shell, it lists that version instead, so that newer
  # GNOME releases load it without a change here.
  shellVersion = lib.versions.major gnome-shell.version;
  minShellVersion = lib.head metadata.shell-version;

  gnomeExtension = stdenvNoCC.mkDerivation (finalAttrs: {
    pname = "gnome-shell-extension-nixos-update-status";
    version = "1";
    src = ./gnome-extension;
    passthru.extensionUuid = metadata.uuid;
    metadataJson = builtins.toJSON (
      metadata
      // lib.optionalAttrs (lib.versionAtLeast shellVersion minShellVersion) {
        shell-version = [ shellVersion ];
      }
    );
    passAsFile = [ "metadataJson" ];
    installPhase = ''
      runHook preInstall
      dir=$out/share/gnome-shell/extensions/${finalAttrs.passthru.extensionUuid}
      mkdir -p $dir
      cp -r . $dir
      cp $metadataJsonPath $dir/metadata.json
      substituteInPlace $dir/extension.js \
        --replace-fail @cli@ ${lib.getExe cli} \
        --replace-fail @console@ ${gnome-console}/bin/kgx
      runHook postInstall
    '';
  });
in
cli
