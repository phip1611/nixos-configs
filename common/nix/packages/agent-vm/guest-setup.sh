#!/usr/bin/env bash
# Sets up the agent-vm session at boot. Runs as root in the guest before
# sshd accepts connections. See guest.nix for the overall picture.

set -euo pipefail

config=/run/agent-vm/config
mkdir -p "$config"
mount -t virtiofs -o ro config "$config"
# Written by the host, see `src/session.rs`.
# shellcheck source=/dev/null
. "$config/session.env"

# A user with the same name, UID, and home path as on the host. There is no
# password: login only works with the per-VM SSH key.
getent group "$AVM_GID" >/dev/null || echo "avm:x:$AVM_GID:" >>/etc/group
echo "$AVM_USER:x:$AVM_UID:$AVM_GID::$AVM_HOME:/run/current-system/sw/bin/bash" >>/etc/passwd
echo "$AVM_USER:*:1::::::" >>/etc/shadow

install -d -m 0700 -o "$AVM_UID" -g "$AVM_GID" "/run/user/$AVM_UID"

# The home directory, on the guest's tmpfs.
install -d -m 0700 -o "$AVM_UID" -g "$AVM_GID" "$AVM_HOME"

as_user() {
  setpriv --reuid="$AVM_UID" --regid="$AVM_GID" --clear-groups "$@"
}

# Shared directories, parents first. Mount points are created as the user
# if possible, so that new directories in the home belong to the user.
while IFS=$'\t' read -r tag mode path; do
  if [ ! -d "$path" ]; then
    as_user mkdir -p "$path" 2>/dev/null || mkdir -p "$path"
  fi
  mount -t virtiofs -o "$mode" "$tag" "$path"
done <"$config/mounts"

# sshd starts before systemd-tmpfiles, so create its privilege separation
# directory here.
install -d -m 0555 /var/empty
