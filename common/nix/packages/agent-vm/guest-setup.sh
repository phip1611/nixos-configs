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

# Claude Code names files in the shared state by PID. All VMs boot the same
# way, so their PIDs would collide. Start each VM at a random PID instead,
# in the range up to the kernel's maximum on 64-bit.
echo 4194304 >/proc/sys/kernel/pid_max
echo $((10000 + RANDOM * 64)) >/proc/sys/kernel/ns_last_pid

# The hostname tells VMs apart, e.g. in Remote Control session names.
echo "$AVM_HOSTNAME" >/proc/sys/kernel/hostname
cp --remove-destination "$(readlink -f /etc/hosts)" /etc/hosts
echo "127.0.0.2 $AVM_HOSTNAME" >>/etc/hosts

# A user with the same name, UID, and home path as on the host. There is no
# password: login only works with the per-VM SSH key.
getent group "$AVM_GID" >/dev/null || echo "avm:x:$AVM_GID:" >>/etc/group
echo "$AVM_USER:x:$AVM_UID:$AVM_GID::$AVM_HOME:/run/current-system/sw/bin/bash" >>/etc/passwd
echo "$AVM_USER:*:1::::::" >>/etc/shadow
# Passwordless sudo, see guest.nix.
sed -i -E "s/^(wheel:[^:]*:[^:]*:)(.*)$/\1\2${AVM_USER}/" /etc/group
# For rootless Podman.
echo "$AVM_USER:100000:65536" >>/etc/subuid
echo "$AVM_USER:100000:65536" >>/etc/subgid

install -d -m 0700 -o "$AVM_UID" -g "$AVM_GID" "/run/user/$AVM_UID"

as_user() {
  setpriv --reuid="$AVM_UID" --regid="$AVM_GID" --clear-groups "$@"
}

# Shared directories, parents first. Mount points inside a share must be
# created as the user, as the host only allows the user's own UID there.
while IFS=$'\t' read -r tag mode path; do
  if [ ! -d "$path" ]; then
    as_user mkdir -p "$path" 2>/dev/null || mkdir -p "$path"
  fi
  mount -t virtiofs -o "$mode" "$tag" "$path"
done <"$config/mounts"

# The host's tools, see `environment.extraInit` in guest.nix.
mkdir -p /etc/profiles/per-user /run/agent-vm
if [ -n "$AVM_HOST_PROFILE" ]; then
  ln -sfn "$AVM_HOST_PROFILE" "/etc/profiles/per-user/$AVM_USER"
fi
if [ -n "$AVM_HOST_SYSTEM" ]; then
  ln -sfn "$AVM_HOST_SYSTEM" /run/agent-vm/host-system
fi

# The host's home-manager files (dotfiles, global CLAUDE.md), as symlinks.
# They always follow the host's current generation and replace changes made
# in the VM.
if [ -n "$AVM_HM_FILES" ]; then
  # Without --no-preserve=mode, directories would get the read-only mode of
  # the store, and the next start couldn't update the links inside them.
  as_user cp -r --symbolic-link --no-dereference --remove-destination \
    --no-preserve=mode "$AVM_HM_FILES/." "$AVM_HOME/"
fi

# The host's Claude settings, and its sessions of the current directory, so
# that `claude --resume` can continue them. The guest copies them, not the
# host: the VM controls its home and could plant symlinks there. A session
# that the VM continued keeps the VM's version: copy only what the VM lacks,
# or what the host only appended to (sessions are append-only logs).
if [ -f "$config/claude-settings.json" ]; then
  as_user mkdir -p "$AVM_HOME/.claude"
  as_user cp --remove-destination "$config/claude-settings.json" \
    "$AVM_HOME/.claude/settings.json"
fi
if [ -d /run/agent-vm/host-sessions ]; then
  # The inner script expands its variables itself.
  # shellcheck disable=SC2016
  as_user env DST="$AVM_HOME/.claude/projects/$AVM_PROJECT_KEY" bash -c '
    cd /run/agent-vm/host-sessions
    find . -type f -printf "%P\0" |
      while IFS= read -r -d "" f; do
        if [ -e "$DST/$f" ]; then
          len=$(stat -c %s "$DST/$f")
          if [ "$(stat -c %s "$f")" -le "$len" ] || ! cmp -s -n "$len" "$f" "$DST/$f"; then
            continue
          fi
        fi
        mkdir -p "$(dirname "$DST/$f")"
        cp "$f" "$DST/$f"
      done
  '
fi

mkdir -p /etc/nix
for file in nix.conf registry.json; do
  if [ -f "$config/$file" ]; then
    ln -sfn "$config/$file" "/etc/nix/$file"
  fi
done

# Public keys and known_hosts for SSH and commit signing. The private key
# stays on the host.
shopt -s nullglob
ssh_files=("$config"/ssh/*)
if [ ${#ssh_files[@]} -gt 0 ]; then
  as_user mkdir -p -m 0700 "$AVM_HOME/.ssh"
  as_user cp -f "${ssh_files[@]}" "$AVM_HOME/.ssh/"
fi

# Without --ssh, the host's ssh-agent refuses SSH logins. Use HTTPS and the
# GitHub token for GitHub instead, so that fetch and push keep working.
if [ "$AVM_SSH" != 1 ]; then
  ln -sfn /etc/agent-vm/github-https.gitconfig /etc/gitconfig
fi

# Port forwards (--port, --publish). --no-block: this unit is still
# starting.
while read -r direction port; do
  systemctl start --no-block "agent-vm-port@$direction-$port.service"
done <"$config/forwards"

# sshd starts before systemd-tmpfiles, so create its privilege separation
# directory here.
install -d -m 0555 /var/empty
