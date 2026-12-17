{
  callPackage,
  lib,
  makeWrapper,
  python3,
  ruff,
  runCommand,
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

in
cli
