#!/usr/bin/env bash
# Overwrite what this client put on a rental, just before the instance is deleted.
# Sent over pinned SSH by destroy, so it also works on rentals from older clients.
# Setup leaves a copy on the host for the timer that wipes before the deadline.
#
# The system itself stays, and so does the deadline timer: it lives on this same disk,
# and is all that ends the billing if the provider then refuses to delete the instance.
set -euo pipefail

wipe_die() { echo "$*"; exit 1; }

# The ID must match, so this can never run on a machine that is not the rental.
wipe_identity() {
  [[ "$1" =~ ^[0-9]+$ ]] && tr -d '"' 2>/dev/null <"$root/etc/environment" |
    grep -Eq "^CONTAINER_ID=(C[.])?$1\$" || wipe_die "this host is not instance $1"
}

wipe_mounts() { df --output=target "$@" 2>/dev/null | tail -n +2 | sort -u; }
wipe_free() { echo $(( $(stat -f -c '%f * %S' "$1") )); }

# Everything that has the data open. Stopping the setup unit also ends the guest,
# which was started from it.
wipe_stop() {
  local ids
  systemctl stop artex-cloud-check.service >/dev/null 2>&1 || true
  pkill -KILL -u preview-vm >/dev/null 2>&1 || true
  ids="$(docker ps -aq 2>/dev/null || true)"
  # shellcheck disable=SC2086
  [[ -z "$ids" ]] || docker rm -f $ids >/dev/null 2>&1 || true
  systemctl stop docker.socket docker.service containerd.service >/dev/null 2>&1 || true
}

# Swap can hold pages of the guest's memory.
wipe_swap() {
  local name type
  swapon --show=NAME,TYPE --noheadings 2>/dev/null | while read -r name type; do
    swapoff "$name" || exit 1
    case "$type" in
      file) rm -f "$name" ;;
      partition) shred -n 0 -z "$name" ;;
    esac || exit 1
  done
}

# Fill the free space with zeros, which covers every file deleted before it. The first
# pass is fast and stops short of the last few MB. The second takes what is left.
wipe_fill() {
  local file="$1/.artex-cloud-wipe" free
  dd if=/dev/zero of="$file" bs=4M oflag=direct >/dev/null 2>&1 || true
  dd if=/dev/zero of="$file.tail" bs=4k conv=fsync >/dev/null 2>&1 || true
  sync
  free="$(wipe_free "$1")" || free=""
  rm -f "$file" "$file.tail"
  # A filesystem keeps a small reserve that even root cannot fill.
  [[ "$free" =~ ^[0-9]+$ ]] && (( free < 64 * 1024 * 1024 )) || return 1
  # Hand the blocks back to the provider's storage too, where it supports that.
  fstrim "$1" >/dev/null 2>&1 || true
}

wipe_host() {
  local root="${ARTEX_CLOUD_WIPE_ROOT:-}"   # for tests; nothing on a host sets it
  local home="$root/root/artex-cloud" dir mount mounts
  local private=("$home" "$root/var/lib/artex-preview-vm" "$root/var/lib/artex-preview" "$root/var/tmp/artex-cloud")
  local bulk=("$root/data/model-data" "$root/var/lib/docker" "$root/var/lib/containerd" "$root/var/log/journal")
  local present=("$root/")
  wipe_identity "$1"
  # An interrupted wipe goes on running. Wait for it instead of competing.
  exec 9>"$root/run/artex-cloud-wipe.lock"
  flock 9
  # Setup writes "stage" along with its inputs. "wiping" marks an unfinished wipe.
  if [[ ! -e "$home/stage" && ! -e "$home/wiping" ]]; then
    echo empty
    return 0
  fi
  : >"$home/wiping"
  wipe_stop
  for dir in "${private[@]}" "${bulk[@]}"; do
    [[ ! -d "$dir" ]] || present+=("$dir")
  done
  mounts="$(wipe_mounts "${present[@]}")" && [[ -n "$mounts" ]] || wipe_die "cannot find the filesystems to wipe"

  # Keys, logs and the guest's disk go first and in place, in case time runs out.
  for dir in "${private[@]}"; do
    [[ -d "$dir" ]] || continue
    find "$dir" -type f ! -path "$home/deadline" ! -path "$home/wipe.sh" ! -path "$home/wiping" -exec shred -n 0 -z -u {} + >/dev/null 2>&1 ||
      wipe_die "could not overwrite the private files"
  done
  wipe_swap >/dev/null 2>&1 || wipe_die "could not clear swap"
  for dir in "${bulk[@]}"; do
    [[ -d "$dir" ]] || continue
    find "$dir" -mindepth 1 -delete >/dev/null 2>&1 || wipe_die "could not delete ${dir#"$root"}"
  done
  # The kernel log has the guest's connections. The loggers hold their files open.
  find "$root/var/log" -type f -delete >/dev/null 2>&1 || wipe_die "could not delete the system logs"
  systemctl try-restart systemd-journald.service rsyslog.service >/dev/null 2>&1 || true

  while IFS= read -r mount; do
    wipe_fill "$mount" || wipe_die "could not overwrite all free space on $mount"
  done <<<"$mounts"
  rm -f "$home/wiping"
  echo wiped
}
