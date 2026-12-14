# Lists all NixOS options of the common NixOS modules with their default
# value.
#
# The defaults come from the option declarations, including `defaultText`,
# as in the NixOS manual. Unlike the configured values of a system, this
# never evaluates arbitrary values, such as a flake's `self`, which refers
# to itself and can't be printed.

{
  self,

  ansi,
  lib,
  writeShellScriptBin,
  writeText,
  ...
}:

let
  # Any host works, as long as it imports all common NixOS modules.
  DEFAULT_HOST = "homepc";
  inherit (self.nixosConfigurations.${DEFAULT_HOST}) options;
  # Same filter as the NixOS manual.
  docs = builtins.filter (opt: opt.visible && !opt.internal) (
    lib.optionAttrSetToDocList options.phip1611
  );
  optionList = writeText "common-nixos-options" (
    lib.concatMapStrings (opt: "${opt.name} = ${opt.default.text or "<no default>"};\n") docs
  );
in
writeShellScriptBin "list-common-nixos-options" ''
  export PATH="${lib.makeBinPath [ ansi ]}:$PATH"

  echo -ne "$(ansi bold)Printing all configuration options of the phip1611 common module$(ansi reset) "
  echo -e "$(ansi bold)with their default value:$(ansi reset)"

  cat ${optionList}
''
