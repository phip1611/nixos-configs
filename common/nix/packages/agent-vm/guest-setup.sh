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

# Agents may name files in the shared state by PID, e.g. Claude Code's
# ~/.claude/sessions/<PID>.json. All VMs boot the same way, so their PIDs
# would collide. Start each VM at a random PID instead, in the range up to
# the kernel's maximum on 64-bit.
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

# The host's home-manager files (dotfiles, the agents' global instructions),
# as symlinks. They always follow the host's current generation and replace
# changes made in the VM.
if [ -n "$AVM_HM_FILES" ]; then
  # Without --no-preserve=mode, directories would get the read-only mode of
  # the store, and the next start couldn't update the links inside them.
  as_user cp -r --symbolic-link --no-dereference --remove-destination \
    --no-preserve=mode "$AVM_HM_FILES/." "$AVM_HOME/"
fi

# The host's Claude settings, and its sessions of the current directory, so
# that `claude --resume` can continue them. The guest copies them, not the
# host: the VM controls its home and could plant symlinks there.
if [ -f "$config/claude-settings.json" ]; then
  as_user mkdir -p "$AVM_HOME/.claude"
  as_user cp --remove-destination "$config/claude-settings.json" \
    "$AVM_HOME/.claude/settings.json"
fi

# Copies the host's session files from $1 into the VM's session directory
# $2, if the VM lacks them or the host appended to them, and prints the
# copied ones. Sessions are append-only logs: if the VM's copy is a prefix
# of the host's, the host only appended to it. Otherwise, the VM continued
# the session, and the VM's version stays.
import_sessions() {
  local src=$1 dst=$2 f len
  # NUL-separated paths relative to $src: file names may contain newlines.
  find "$src" -type f -printf "%P\0" |
    while IFS= read -r -d "" f; do
      if [ -e "$dst/$f" ]; then
        len=$(stat -c %s "$dst/$f")
        # Skip if the host has nothing new or the VM continued the session.
        if [ "$(stat -c %s "$src/$f")" -le "$len" ] ||
          ! cmp -s -n "$len" "$src/$f" "$dst/$f"; then
          continue
        fi
      fi
      # As the user, so that the copies belong to the user. Codex sorts
      # sessions by their modification time.
      as_user mkdir -p "$(dirname "$dst/$f")"
      as_user cp --preserve=timestamps "$src/$f" "$dst/$f"
      printf '%s\n' "$f"
    done
}
if [ -d /run/agent-vm/host-sessions ]; then
  import_sessions /run/agent-vm/host-sessions \
    "$AVM_HOME/.claude/projects/$AVM_PROJECT_KEY" >/dev/null
fi

# The host's Codex settings, and its sessions of the current directory, so
# that `codex resume` can continue them. The host copies the sessions into
# the config share, see `src/codex.rs`.
if [ -f "$config/codex-config.toml" ]; then
  as_user mkdir -p "$AVM_HOME/.codex"
  as_user cp --remove-destination "$config/codex-config.toml" \
    "$AVM_HOME/.codex/config.toml"
fi
if [ -d "$config/codex-sessions" ]; then
  copied=$(import_sessions "$config/codex-sessions" "$AVM_HOME/.codex/sessions")
  # Codex lists sessions from an index that it builds from the session files
  # only once. Make its next start index all of them again. Without this,
  # only `codex resume <id>` finds the new ones.
  if [ -n "$copied" ]; then
    for db in "$AVM_HOME"/.codex/state_*.sqlite; do
      [ -e "$db" ] || continue
      as_user sqlite3 "$db" \
        "UPDATE backfill_state SET status = 'pending', last_watermark = NULL WHERE id = 1" ||
        echo "agent-vm: cannot make Codex index its sessions again ($db)" >&2
    done
  fi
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

# sshd starts before systemd-tmpfiles, so create its privilege separation
# directory here.
install -d -m 0555 /var/empty
