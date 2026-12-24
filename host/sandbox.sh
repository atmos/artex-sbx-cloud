#!/usr/bin/env bash
# Vendored artex-sbx 281d405 (0.2.3). Only the guest, firewall, tunnel and panel
# helpers needed by the verification environment. MIT, see LICENSE.
# shellcheck disable=SC2016,SC2034
set -euo pipefail

CTL_VERSION="0.2.3"
CTL="artex-sbx"

# ---- where things are ---------------------------------------------------------
self="${BASH_SOURCE[0]}"
while [ -L "$self" ]; do
  link="$(readlink "$self")"
  case "$link" in /*) self="$link" ;; *) self="$(dirname "$self")/$link" ;; esac
done
HOME_DIR="$(cd "$(dirname "$self")/.." && pwd)"
# The state directory (allow-list, artex.env, the guest's disk, backups, ...):
# ARTEX_SBX_STATE, else the state/ of a git checkout that has one, else a directory of
# its own in the user's state directory, so an install that is replaced on upgrade
# or a clone that is cleaned or deleted takes none of it along. The checkout test
# matters: for a copy in ~/.local/bin, "../state" is ~/.local/state itself.
if [ -n "${ARTEX_SBX_STATE:-}" ]; then STATE="$ARTEX_SBX_STATE"
elif [ -d "$HOME_DIR/state" ] && [ -e "$HOME_DIR/.git" ]; then STATE="$HOME_DIR/state"
else STATE="${XDG_STATE_HOME:-$HOME/.local/state}/artex-sbx"
fi

# The one ARTEX this runs: the tag, and the commit that tag has to be.
ARTEX_REPO="${ARTEX_SBX_REPO:-https://github.com/BaaRai/ARTEX}"
ARTEX_REF="v0.7.2"
ARTEX_COMMIT="1418228fc374b9df6bcb2fa1dded695571bf7ceb"

NAME="artex-sandbox"                            # the guest, as QEMU and the guest itself name it
GUEST_USER="artex"
MEMORY_MB="${ARTEX_SBX_MEMORY_MB:-24576}"
CPUS="${ARTEX_SBX_CPUS:-6}"
DISK_GB="${ARTEX_SBX_DISK_GB:-36}"
BUILD_DNS="${ARTEX_SBX_BUILD_DNS:-1.1.1.1 9.9.9.9}"
BUILD_MINUTES="${ARTEX_SBX_BUILD_MINUTES:-90}"
# What the guest may send, as the kernel counts it. 0 is no limit.
UP_KBIT="${ARTEX_SBX_UP_KBIT:-1000}"            # in a second, all connections together
UP_HOUR_MB="${ARTEX_SBX_UP_HOUR_MB:-200}"       # to one address:port in an hour, unless the entry has its own

# Ubuntu 24.04 for amd64, pinned by release date and checksum.
IMAGE_URL="https://cloud-images.ubuntu.com/releases/noble/release-20261017/ubuntu-24.04-server-cloudimg-amd64.img"
IMAGE_SHA256="04e8f2461a16a44e78a370284471f29616cdd9baf1893df25807b71f985b6c94"

# The tap, and the small network on it.
TAP="artex0"
NFT_TABLE="artex_sandbox"
LOG_TAG="artex-sbx"                             # what the table's lines in the kernel log start with
SUBNET="${ARTEX_SBX_SUBNET:-192.168.161}"
GUEST_IP="$SUBNET.1"                          # the guest's one card
HOST_IP="$SUBNET.2"                           # this host's end of the tap
GUEST_MAC="52:54:00:a7:e0:01"
ROUTE_PREF=161                                  # the routing rule that goes with the table

BIND="${ARTEX_SBX_BIND:-127.0.0.1}"             # where the tunnel listens here
WEB_PORT=8787                                   # ARTEX's web UI
PROXY_PORT=8788                                 # ARTEX's recording proxy
APP="/home/$GUEST_USER/artex"                   # the checkout, in the guest

ALLOW_LIST="$STATE/allow-list"
ENV_FILE="$STATE/artex.env"
RESOLVED="$STATE/.resolved"
TUNNEL="$STATE/tunnel.sock"
BACKUPS="$STATE/backups"
CACHE="$STATE/cache"
IMAGE_FILE="$CACHE/${IMAGE_URL##*/}"
RULES="$STATE/guest.nft"                        # what the kernel is given, written by this script
VM_HOME=/var/lib/artex-preview-vm
DISK="$VM_HOME/guest.qcow2"
SEED="$VM_HOME/seed.iso"                          # the guest's first-boot settings (cloud-init)
KEY="$STATE/ssh.key"                            # this host's key for the guest
KNOWN="$STATE/ssh.known"                        # the guest's host key, made here before it first boots
QEMU_PID="$VM_HOME/qemu.pid"
QEMU_LOG="$STATE/qemu.log"
CONSOLE="$VM_HOME/console.log"
FWD_OURS="$STATE/forwarding.ours"               # there when this turned the host's IPv4 forwarding on
MARK_OURS="$STATE/src-valid-mark.ours"          # there when this turned src_valid_mark on

# ---- small things -------------------------------------------------------------
if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
  B=$'\033[1m'; R=$'\033[31m'; G=$'\033[32m'; Y=$'\033[33m'; N=$'\033[0m'
else
  B=""; R=""; G=""; Y=""; N=""
fi
step() { printf '%s==>%s %s\n' "$B" "$N" "$*"; }
info() { printf '    %s\n' "$*"; }
warn() { printf '%swarning:%s %s\n' "$Y" "$N" "$*" >&2; }
die()  { printf '%serror:%s %s\n' "$R" "$N" "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }
now()  { date -u +%Y%m%dT%H%M%SZ; }
value() { awk -F= -v k="$1" '$1 == k && !found { sub(/^[^=]*=/, ""); print; found = 1 }'; }

# A host smaller than the defaults were sized for: half its memory, all its processors.
if [ -z "${ARTEX_SBX_MEMORY_MB:-}" ]; then
  host_mb="$(awk '/^MemTotal:/ { print int($2 / 1024) }' /proc/meminfo 2>/dev/null || echo 0)"
  [ "$host_mb" -ge $((MEMORY_MB * 4 / 3)) ] || [ "$host_mb" -eq 0 ] || MEMORY_MB=$((host_mb / 2))
fi
if [ -z "${ARTEX_SBX_CPUS:-}" ]; then
  host_cpus="$(nproc 2>/dev/null || echo "$CPUS")"
  [ "$host_cpus" -ge "$CPUS" ] || CPUS="$host_cpus"
fi
have shasum || shasum() { [ "$1" != -a ] || shift 2; sha256sum "$@"; }

init_state() {
  mkdir -p "$STATE" "$BACKUPS" "$CACHE"
  chmod 700 "$STATE" "$BACKUPS"
  [ -f "$ALLOW_LIST" ] || : > "$ALLOW_LIST"
  [ -f "$RESOLVED" ] || : > "$RESOLVED"
  if [ ! -f "$ENV_FILE" ]; then
    cat > "$ENV_FILE" <<EOF
# Environment for ARTEX. $CTL copies this into the guest's .env at \`up\`
# and \`restart\`, and saves the model below as the LLM profile \`artex.env\`, which the
# web UI lists under System, LLM. Or leave the model out and set it there.
#
# Whatever ARTEX talks to must also be on the allow-list:
#   $CTL network-allow-list add http://192.168.1.20:4000 llm-gateway
#
# The model: take the # off and set your own. This example is an OpenAI-compatible
# server on the local network.
# ARTEX_LLM_PROVIDER=openai
# ARTEX_LLM_BASE_URL=http://192.168.1.20:4000/v1
# ARTEX_LLM_MODEL=my-model
# A model server on a private address: named here too, or the UI's model list and
# connection test refuse it.
# ARTEX_LLM_PRIVATE_ENDPOINTS=192.168.1.20:4000
# The gateway's key for ARTEX. Give it one that is good for that model and nothing else.
# OPENAI_API_KEY=
# ANTHROPIC_API_KEY=
#
# Set by $CTL, whatever is written here: POSTGRES_*, ARTEX_PG_*,
# ARTEX_RUNNER_*, ARTEX_SANDBOX, ARTEX_ALLOW_UNISOLATED, ARTEX_HOST_*, ARTEX_BIND_ADDR,
# ARTEX_VERSION, ARTEX_REVISION, and the worker, proxy and network names.
EOF
    chmod 600 "$ENV_FILE"
  fi
}

# ---- root ---------------------------------------------------------------------------
# Every step that needs root goes through here, as one sudo call each. QEMU, ssh and
# everything else run as you.
can_ask() { { : > /dev/tty; } 2>/dev/null; }
# `return $?`, not a bare `return`: in an EXIT trap (close_window runs in one) a bare
# return gives the status from before the trap, which is the failure that led there.
root() {
  if [ "$(id -u)" = 0 ]; then "$@"; return $?; fi
  sudo -n true 2>/dev/null || can_ask \
    || die "sudo needs a password here and there is no terminal to ask on: run this from a terminal"
  sudo -p "[sudo] password for %u on %h: " "$@"
}
# The same, but never asks: 2 when it would have had to.
root_quiet() {
  if [ "$(id -u)" = 0 ]; then "$@"; return $?; fi
  sudo -n true 2>/dev/null || return 2
  sudo -n "$@"
}
# sudo forgets a password after some minutes, and a build takes longer.
HOLD=""
hold_sudo() {
  [ "$(id -u)" != 0 ] || return 0
  ( while sleep 50; do sudo -n -v 2>/dev/null || exit 0; done ) >/dev/null 2>&1 &
  HOLD=$!
}
drop_sudo() { [ -z "$HOLD" ] || kill "$HOLD" 2>/dev/null || true; HOLD=""; }

need_tools() {
  [ "$(uname -m)" = x86_64 ] || die "this host is $(uname -m): only x86_64 is built so far"
  local t missing=""
  for t in qemu-system-x86_64 qemu-img nft ip ssh ssh-keygen curl sha256sum getent sysctl; do
    have "$t" || missing="$missing $t"
  done
  have genisoimage || have mkisofs || have xorriso || have cloud-localds || missing="$missing genisoimage"
  [ "$(id -u)" = 0 ] || have sudo || missing="$missing sudo"
  [ -z "$missing" ] || die "not installed:$missing
       Debian, Ubuntu:  sudo apt install qemu-system-x86 qemu-utils nftables iproute2 openssh-client curl genisoimage
       Fedora:          sudo dnf install qemu-system-x86-core qemu-img nftables iproute openssh-clients curl genisoimage
       Arch:            sudo pacman -S qemu-base nftables iproute2 openssh curl cdrtools"
  need_kvm
}
# What this host runs in, when it is itself a virtual machine: "VMware", or the vendor
# its firmware names. Nothing when it is not one.
outer_vm() {
  local vendor
  vendor=$(cat /sys/class/dmi/id/sys_vendor 2>/dev/null) || vendor=""
  case "$vendor" in VMware*) echo VMware; return 0 ;; esac
  grep -qE '^flags.*\bhypervisor\b' /proc/cpuinfo 2>/dev/null || return 1
  echo "${vendor:-unknown hypervisor}"
}
# /dev/kvm, readable and writable by this user. When it is not, say which of the
# reasons it is: each has a different remedy.
need_kvm() {
  local dev=/dev/kvm me owner group mode vm
  [ -r "$dev" ] && [ -w "$dev" ] && return 0
  me=$(id -un)
  if [ ! -e "$dev" ]; then
    if ! grep -qE '^flags.*\b(vmx|svm)\b' /proc/cpuinfo 2>/dev/null; then
      vm=$(outer_vm || true)
      case "$vm" in
        VMware) die "this host has no $dev: it is a VMware virtual machine, and nested virtualization is off for it.
       Shut this virtual machine down, turn the setting on, and start it again:
         Workstation:  Settings > Processors > Virtualize Intel VT-x/EPT or AMD-V/RVI
         Fusion:       Settings > Processors & Memory > Advanced options >
                       Enable hypervisor applications in this virtual machine
         ESXi:         Edit Settings > CPU > Expose hardware assisted virtualization to the guest OS
         or in its .vmx file:  vhv.enable = \"TRUE\"
       If Workstation on Windows then says VT-x is not supported on this platform, Hyper-V
       or Memory Integrity is on in Windows: turn them off and restart Windows." ;;
        ?*) die "this host has no $dev: it is a virtual machine ($vm), and nested virtualization is off for it.
       Turn nested virtualization on for this virtual machine in the hypervisor that runs it." ;;
      esac
      die "this host has no $dev, and its CPU shows neither vmx nor svm.
       Hardware virtualization is off in the firmware (Intel VT-x, AMD-V or SVM), or this
       host is itself a virtual machine without nested virtualization."
    fi
    die "this host has no $dev, though its CPU has hardware virtualization: the KVM module is not loaded.
       Now:        sudo modprobe $(grep -qw vmx /proc/cpuinfo && echo kvm_intel || echo kvm_amd)
       And if that is refused, look at: sudo dmesg | grep -i kvm"
  fi
  owner=$(stat -c %U "$dev" 2>/dev/null) group=$(stat -c %G "$dev" 2>/dev/null) mode=$(stat -c %a "$dev" 2>/dev/null)
  # In the group as the system has it, but not in this login: it began before the change.
  if [ -n "$group" ] && id -nG "$me" 2>/dev/null | tr ' ' '\n' | grep -qx "$group"; then
    die "$me is in the group $group, which owns $dev, but this login began before that: log in again.
       Over ssh, a shared connection (ControlMaster) is still the old login. Close it from
       where you ran this:  ssh -O exit <host>
       On this host itself, without logging out:  sg $group -c '$CTL up'"
  fi
  case "$mode" in
    *[67]?) : ;;
    *) die "$dev is $owner:$group with mode $mode, which does not let its group read and write it.
       It is 660 for the group kvm where udev's rules are the stock ones: something here changed them." ;;
  esac
  die "$me may not use $dev: it is $owner:$group with mode $mode, and $me is not in the group $group.
       $me is in: $(id -nG "$me" 2>/dev/null)
       Now:        sudo usermod -aG $group $me    and then log in again
       Ansible:    ansible.builtin.user: { name: $me, groups: [$group], append: true }"
}

# ---- ssh to the guest -------------------------------------------------------------
# Over the tap, with a key made here and to a host key made here.
quoted() { local out="" a; for a in "$@"; do out="$out $(printf '%q' "$a")"; done; printf '%s' "$out"; }
GOPTS=(-F /dev/null -i "$KEY" -o IdentitiesOnly=yes -o UserKnownHostsFile="$KNOWN" -o StrictHostKeyChecking=yes
       -o BatchMode=yes -o ConnectTimeout=15 -o LogLevel=ERROR)
gssh()   { ssh "${GOPTS[@]}" "$GUEST_USER@$GUEST_IP" "$@"; }
gssh_t() { ssh "${GOPTS[@]}" -t "$GUEST_USER@$GUEST_IP" "$@"; }
remote() {
  local script="$1"; shift
  printf 'bash -c %q --%s' "$script" "$(quoted "$@")"
}
# guest_run <script> [args...]: the script, in the guest. It travels as an argument,
# so stdin stays free.
guest_run() {
  local script="$1"; shift
  gssh "$(remote "$G_COMMON$script" "$@")"
}

# ---- what runs in the guest -------------------------------------------------------
G_COMMON='set -u
APP="$HOME/artex"
d() { sudo -n docker "$@" </dev/null; }
din() { sudo -n docker "$@"; }   # reads what it is handed on stdin
fail() { echo "failed: $*" >&2; exit 1; }
# What the runner started, which compose does not stop.
clear_sandbox() {
  local ids nets
  ids="$(d ps -aq --filter label=artex.managed_by=artex-runner)" || return 1
  [ -z "$ids" ] || d rm -f $ids >/dev/null || return 1
  nets="$(d network ls -q --filter label=artex.managed_by=artex-runner)" || return 1
  [ -z "$nets" ] || d network rm $nets >/dev/null 2>&1 || true
}
'

# The guest's own settings: its resolver answers containers at the guest's address and
# has nobody to ask, and Docker sends containers there. Arguments: the resolver
# settings, Docker daemon settings, that address.
G_SETTINGS='resolver="$1"; daemon="$2"; address="$3"
put() { # put <path> <mode> <text>: true when the file changed
  local new; new="$(mktemp)" || fail "mktemp"
  printf "%s\n" "$3" > "$new"
  if sudo -n cmp -s "$new" "$1"; then rm -f "$new"; return 1; fi
  sudo -n install -D -m "$2" "$new" "$1" || fail "could not write $1"
  rm -f "$new"
}
if put /etc/systemd/resolved.conf.d/artex-sandbox.conf 0644 "$resolver"; then sudo -n systemctl restart systemd-resolved; fi
if put /etc/docker/daemon.json 0644 "$daemon"; then
  if systemctl is-active -q docker 2>/dev/null; then sudo -n systemctl restart docker || fail "could not restart Docker"; fi
fi
ss -lnu 2>/dev/null | grep -q "$address:53 " || sudo -n systemctl restart systemd-resolved
echo "done=yes"
'
# The guest asks the build's DNS servers for names while a build window is open, and
# nobody otherwise. Kept as a file, not as a runtime setting: a package upgrade restarts
# the resolver. Argument: the servers.
G_DNS_OPEN='conf=/etc/systemd/resolved.conf.d/zz-artex-sandbox-build.conf
printf "[Resolve]\nDNS=%s\nDomains=~.\n" "$1" | sudo -n tee "$conf" >/dev/null || fail "could not set the build DNS server"
sudo -n systemctl restart systemd-resolved || fail "could not restart the resolver"
for try in 1 2 3 4 5; do getent hosts archive.ubuntu.com >/dev/null && exit 0; sleep 3; done
fail "the guest cannot resolve archive.ubuntu.com with the window open: nothing it sends gets through the firewall"
'
# Sets the guest's clock while the window is open. A build does not need it to work: if
# nothing answers, it goes on with the clock the guest booted with.
G_TIME_SYNC='sudo -n systemctl enable --now systemd-timesyncd >/dev/null 2>&1
sudo -n systemctl restart systemd-timesyncd || { echo "    note: could not start time sync in the guest"; exit 0; }
for try in $(seq 30); do
  [ "$(timedatectl show -p NTPSynchronized --value 2>/dev/null)" != yes ] || { echo "    the guest clock is synced"; exit 0; }
  sleep 1
done
echo "    note: no time server answered; the guest keeps the clock it booted with"
'
# Time sync goes off with the window: its servers are out of reach from then on, and its
# retries would fill the log of blocked connections.
G_WINDOW_CLOSE='sudo -n systemctl disable --now systemd-timesyncd >/dev/null 2>&1
conf=/etc/systemd/resolved.conf.d/zz-artex-sandbox-build.conf
if sudo -n test -e "$conf"; then sudo -n rm -f "$conf"; sudo -n systemctl restart systemd-resolved; fi
true
'

# Packages up to date, Docker from the Ubuntu archive (not get.docker.com).
G_PROVISION='set -e
apt() { sudo -n env DEBIAN_FRONTEND=noninteractive apt-get -q -o DPkg::Lock::Timeout=300 "$@" </dev/null; }
apt update
apt -y upgrade
apt -y install ca-certificates git curl openssl docker.io docker-buildx docker-compose-v2
sudo -n usermod -aG docker "$USER"
sudo -n systemctl enable --now docker
sudo -n systemctl restart systemd-resolved
d info >/dev/null || fail "Docker in the guest does not answer"
echo "done=yes"
'

# The checkout at the pin. Arguments: repository, tag, commit.
G_CHECKOUT='repo="$1"; ref="$2"; commit="$3"
if [ ! -d "$APP/.git" ]; then
  git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$ref" "$repo" "$APP" || fail "could not clone $repo at $ref"
fi
head="$(git -C "$APP" rev-parse HEAD)"
if [ "$head" != "$commit" ]; then
  git -C "$APP" fetch --quiet --depth 1 origin "refs/tags/$ref:refs/tags/$ref" || fail "could not fetch $ref"
  git -C "$APP" -c advice.detachedHead=false checkout --quiet "$ref" || fail "could not check out $ref"
  head="$(git -C "$APP" rev-parse HEAD)"
fi
[ "$head" = "$commit" ] || fail "$ref is $head, not the pinned commit $commit. A tag that moved is not the release that was read."
[ -z "$(git -C "$APP" status --porcelain --untracked-files=no)" ] || echo "    note: the checkout has local changes; the images are built from them"
echo "done=yes"
'

# Writes the .env ARTEX reads: the two secrets (made once, kept in the guest), what this
# tool fixes, then the lines of state/artex.env it does not own. Arguments: tag, commit.
# Prints env=changed when ARTEX has to read it again.
G_ENV='ref="$1"; commit="$2"; user="$HOME/.artex-env.user"; secrets="$HOME/.artex-secrets"
[ -d "$APP" ] || fail "there is no checkout yet"
if [ ! -f "$secrets" ]; then
  ( umask 077; printf "POSTGRES_PASSWORD=%s\nARTEX_RUNNER_TOKEN=%s\n" "$(openssl rand -hex 24)" "$(openssl rand -hex 32)" > "$secrets" ) || fail "could not make the secrets"
fi
owned="^[[:space:]]*(POSTGRES_|ARTEX_PG_|ARTEX_RUNNER_|ARTEX_SANDBOX|ARTEX_ALLOW_UNISOLATED|ARTEX_HOST_|ARTEX_BIND_ADDR|ARTEX_VERSION|ARTEX_REVISION|ARTEX_WORKER_IMAGE|ARTEX_EGRESS_|ARTEX_TASK_NET_|ARTEX_WORKSPACE_ROOT|ARTEX_AUDIT_ROOT)[A-Z_]*="
( umask 077
  {
    echo "# Written by artex-sbx at every up and restart. Edit state/artex.env where you run it."
    cat "$secrets"
    echo "ARTEX_VERSION=$ref"
    echo "ARTEX_REVISION=$commit"
    echo "ARTEX_SANDBOX=required"
    echo "ARTEX_BIND_ADDR=127.0.0.1"
    echo "ARTEX_HOST_WORKSPACE_ROOT=$APP/data/tasks"
    echo "ARTEX_HOST_AUDIT_ROOT=$APP/data/egress-audit"
    [ -f "$user" ] && grep -Ev "$owned" "$user" | grep -E "^[[:space:]]*[A-Za-z_][A-Za-z0-9_]*=" || true
  } > "$APP/.env.new" ) || fail "could not write .env"
rm -f "$user"
if [ -f "$APP/.env" ] && cmp -s "$APP/.env" "$APP/.env.new"; then rm -f "$APP/.env.new"; echo "env=same"
else mv "$APP/.env.new" "$APP/.env"; echo "env=changed"; fi
'

# Builds the four images from the checkout and fetches PostgreSQL. Argument: commit.
G_PINS='mark="# artex-sbx: on the allow-list"
new="$(mktemp)" || fail "mktemp"
grep -vF "$mark" /etc/hosts > "$new"; [ "$?" -le 1 ] || fail "could not read /etc/hosts"
for pin in "$@"; do printf "%s %s\n" "$pin" "$mark" >> "$new"; done
if ! cmp -s "$new" /etc/hosts; then
  sudo -n install -m 0644 "$new" /etc/hosts.artex-sandbox && sudo -n mv -f /etc/hosts.artex-sandbox /etc/hosts || fail "could not write /etc/hosts"
  sudo -n resolvectl flush-caches 2>/dev/null || true
fi
rm -f "$new"
echo "done=yes"
'

# Starts the stack and waits for ARTEX to say it is healthy. Arguments: seconds, the
# address the resolver answers containers at.
G_UP='patience="${1:-240}"; address="$2"
cd "$APP" || fail "there is no checkout: run artex-sbx setup"
conf=/etc/systemd/resolved.conf.d/zz-artex-sandbox-build.conf
if sudo -n test -e "$conf"; then sudo -n rm -f "$conf"; sudo -n systemctl restart systemd-resolved; fi
ss -lnu 2>/dev/null | grep -q "$address:53 " || sudo -n systemctl restart systemd-resolved
d compose up -d --no-build --pull never >/dev/null 2>&1 || d compose up -d --no-build --pull never || fail "docker compose up failed"
waited=0
until [ "$(curl -s -m 3 -o /dev/null -w "%{http_code}" http://127.0.0.1:8787/api/health 2>/dev/null)" = 200 ]; do
  [ "$waited" -ge "$patience" ] && fail "ARTEX did not answer within $patience seconds (artex-sbx logs)"
  sleep 3; waited=$((waited + 3))
done
echo "done=yes"
'

# The model in .env, saved as an LLM profile named artex.env. ARTEX v0.7.2 runs tasks on
# a model that is only in its environment, but its web UI (System, LLM) lists profiles
# and nothing else, so there the model looks unset. The row is written when it is
# missing, or when the model in .env is not the one written last; a profile edited in
# the UI stays as edited until then. It becomes the active profile only when there is
# none. The key goes in as text on stdin: ARTEX seals a key it finds in the clear when
# it starts, and reads its profiles then, so the panel is started again after a write.
# Prints llm=saved|same|none|nokey|env, and model= and base=.
G_LLM='cd "$APP" || fail "there is no checkout"
get() {
  local v
  v="$(awk -F= -v k="$1" "\$1 == k && !f { sub(/^[^=]*=/, \"\"); print; f = 1 }" .env)"
  case "$v" in \"*\") v="${v#\"}"; v="${v%\"}" ;; esac
  printf "%s" "$v"
}
provider="$(get ARTEX_LLM_PROVIDER | tr "[:upper:]" "[:lower:]" | tr -d "[:space:]")"
model="$(get ARTEX_LLM_MODEL)"; base="$(get ARTEX_LLM_BASE_URL)"; proxy="$(get ARTEX_LLM_PROXY)"
okey="$(get OPENAI_API_KEY)"; akey="$(get ANTHROPIC_API_KEY)"
# As agent.FromEnv reads them in ARTEX.
if [ -z "$provider" ]; then
  if [ -n "$akey" ]; then provider=anthropic; elif [ -n "$okey" ]; then provider=openai; else echo "llm=none"; exit 0; fi
fi
case "$provider" in
  openai) format=openai; key="$okey"; : "${model:=gpt-4o}" ;;
  openai-responses) format=openai-responses; key="$okey"; : "${model:=gpt-5}" ;;
  ollama) format=ollama; key=""; : "${model:=llama3.2}" ;;
  bedrock-gateway) echo "llm=env"; exit 0 ;;   # its token and headers stay in the environment
  *) format=anthropic; key="$akey"; : "${model:=claude-opus-4-8}" ;;
esac
echo "model=$model"; echo "base=$base"
if [ -z "$key" ] && [ "$format" != ollama ]; then echo "llm=nokey"; exit 0; fi
psql() { din compose exec -T postgres psql -U artex -d artex -v ON_ERROR_STOP=1 -qAt "$@"; }
mark="$HOME/.artex-llm-saved"
print="$(printf "%s\n" "$format" "$base" "$proxy" "$model" "$key" | sha256sum | cut -d" " -f1)"
there="$(echo "SELECT count(*) FROM llm_profiles WHERE name = \$\$artex.env\$\$" | psql)" || fail "could not read the LLM profiles of ARTEX"
if [ "$there" = 1 ] && [ "$(cat "$mark" 2>/dev/null)" = "$print" ]; then echo "llm=same"; exit 0; fi
# Each value between dollar quotes with a tag made here, so that nothing in it is read as SQL.
tag="q$(openssl rand -hex 8)"
case "$format$base$proxy$model$key" in *"$tag"*) fail "try again" ;; esac
q() { printf "\$%s\$%s\$%s\$" "$tag" "$1" "$tag"; }
hint="NULL"; [ "${#key}" -ge 4 ] && hint="chr(8230) || right($(q "$key"), 4)"
printf "%s\n" "INSERT INTO llm_profiles (name, format, base_url, proxy, model, api_key, api_key_hint, is_default)
VALUES ($(q artex.env), $(q "$format"), NULLIF($(q "$base"), \$\$\$\$), NULLIF($(q "$proxy"), \$\$\$\$), $(q "$model"),
        NULLIF($(q "$key"), \$\$\$\$), $hint, NOT EXISTS (SELECT 1 FROM llm_profiles WHERE is_default))
ON CONFLICT (name) DO UPDATE SET format = EXCLUDED.format, base_url = EXCLUDED.base_url, proxy = EXCLUDED.proxy,
        model = EXCLUDED.model, api_key = EXCLUDED.api_key, api_key_hint = EXCLUDED.api_key_hint;" \
  | psql || fail "could not save the model as an LLM profile"
( umask 077; echo "$print" > "$mark" )
d compose restart artex >/dev/null 2>&1 || fail "could not start the panel again"
echo "llm=saved"
'

G_TOKEN='cd "$APP" 2>/dev/null || exit 0
id="$(d compose ps -q artex 2>/dev/null)"; [ -n "$id" ] || exit 0
case "$(curl -fsS -m 3 http://127.0.0.1:8787/api/auth/status 2>/dev/null)" in
  *"\"initialized\":true"*|*"\"password_set\":true"*|*"\"has_password\":true"*) exit 0 ;;
esac
d logs --since "$(d inspect -f "{{.State.StartedAt}}" "$id")" "$id" 2>&1 \
  | sed -n "s/.*Setup token for the \/setup page: //p" | tail -n 1 | tr -cd "A-Za-z0-9_-"
'

resolver_text() {
  cat <<EOF
[Resolve]
DNSStubListenerExtra=$GUEST_IP
FallbackDNS=
LLMNR=no
MulticastDNS=no
EOF
}
daemon_text() {
  cat <<EOF
{
  "dns": ["$GUEST_IP"],
  "default-address-pools": [{"base": "172.20.0.0/14", "size": 24}],
  "log-driver": "json-file",
  "log-opts": {"max-size": "20m", "max-file": "3"}
}
EOF
}
plumb() {
  guest_run "$G_SETTINGS" "$(resolver_text)" "$(daemon_text)" "$GUEST_IP" >/dev/null \
    || die "could not write the guest's resolver and Docker settings"
}

# ---- the allow-list ----------------------------------------------------------------
# state/allow-list, a line each:  host:port <TAB> as it was given <TAB> note [<TAB> budget]
# The budget is what the guest may send there in an hour, in MB: 0 is no limit, and
# none, or "-", is the default (ARTEX_SBX_UP_HOUR_MB).
#
# An entry is one host and one TCP port. Nothing else leaves the guest: not another
# port on the same host, not DNS, not ICMP or UDP, not IPv6. A name is resolved on this
# host when the list is applied, and each address it has then is opened on that port.

is_ipv4() {
  local IFS=. o
  case "$1" in *[!0-9.]*) return 1 ;; esac
  printf '%s' "$1" | grep -Eq '^[0-9]{1,3}(\.[0-9]{1,3}){3}$' || return 1
  for o in $1; do
    case "$o" in 0?*) return 1 ;; esac
    [ "$o" -le 255 ] || return 1
  done
}
# parse_endpoint <url | host:port>  ->  EP_HOST EP_PORT EP_SHOWN
parse_endpoint() {
  local in="$1" rest scheme host port
  case "$in" in
    *[[:cntrl:]]*) die "an endpoint must be a single line without control characters" ;;
    http://*)  scheme=http;  rest="${in#http://}" ;;
    https://*) scheme=https; rest="${in#https://}" ;;
    tcp://*)   scheme=tcp;   rest="${in#tcp://}" ;;
    *://*)     die "not a scheme this knows (http, https, tcp): $in" ;;
    *)         scheme=tcp;   rest="$in" ;;
  esac
  rest="${rest%%/*}"; rest="${rest%%\?*}"; rest="${rest%%#*}"
  case "$rest" in
    "")   die "no host in: $in" ;;
    *@*)  die "leave the user and password out: $in" ;;
    \[*|*:*:*) die "IPv6 is not supported: the firewall drops all of it: $in" ;;
  esac
  if [ "${rest#*:}" != "$rest" ]; then host="${rest%%:*}"; port="${rest##*:}"; else host="$rest"; port=""; fi
  if [ -z "$port" ]; then
    case "$scheme" in
      http) port=80 ;; https) port=443 ;;
      *) die "which port? write it as host:port or with http:// or https://: $in" ;;
    esac
  fi
  case "$port" in ""|*[!0-9]*) die "not a port: $port" ;; esac
  [ "$port" -ge 1 ] && [ "$port" -le 65535 ] || die "not a port: $port"
  port=$((10#$port))
  host="$(printf '%s' "$host" | tr 'A-Z' 'a-z')"
  if is_ipv4 "$host"; then
    case "$host" in
      127.*|0.*|169.254.*|22[4-9].*|2[3-5][0-9].*) die "not an address a guest can be let to: $host" ;;
      "$SUBNET".*) die "$host is on the tap's own network: it is the guest or this host" ;;
      172.17.*|172.2[0-3].*) die "$host is in the range Docker uses inside the guest: the guest routes it to its own containers, never to the tap" ;;
    esac
  else
    printf '%s' "$host" | grep -Eq '^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)*[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$' \
      || die "not a host name or an IPv4 address (no wildcards): $host"
    case "$host" in
      localhost|*.localhost) die "localhost in the guest is the guest. Name the machine: $host" ;;
      *[!0-9.]*) ;;
      *) die "not an IPv4 address: $host" ;;
    esac
  fi
  EP_HOST="$host"; EP_PORT="$port"
  case "$scheme" in
    http)  if [ "$port" = 80 ];  then EP_SHOWN="http://$host";  else EP_SHOWN="http://$host:$port";  fi ;;
    https) if [ "$port" = 443 ]; then EP_SHOWN="https://$host"; else EP_SHOWN="https://$host:$port"; fi ;;
    *)     EP_SHOWN="$host:$port" ;;
  esac
}
# Both fields must describe the same single endpoint. Only the validated address
# and port may become part of the rules loaded by root.
check_entry() {
  local EP_HOST EP_PORT EP_SHOWN
  parse_endpoint "$2"
  [ "$1" = "$EP_HOST:$EP_PORT" ] && [ "$2" = "$EP_SHOWN" ] || die "invalid allow-list entry for $2"
}
al_has() { awk -F'\t' -v k="$1" '$1 == k { f = 1 } END { exit !f }' "$ALLOW_LIST"; }
# Whether the list opens host:port: as an entry itself, or as an address one of its
# names stands for.
al_covers() {
  al_has "$1" && return 0
  local host="${1%:*}" port="${1##*:}" key a
  while IFS=$'\t' read -r key _; do
    [ -n "$key" ] && [ "${key##*:}" = "$port" ] || continue
    for a in $(addresses_of "${key%:*}"); do [ "$a" != "$host" ] || return 0; done
  done < "$ALLOW_LIST"
  return 1
}
al_count() { awk 'NF { n++ } END { print n + 0 }' "$ALLOW_LIST"; }
al_names() { awk -F'\t' 'NF { h = $1; sub(/:[0-9]+$/, "", h); if (h ~ /[a-z]/ && !seen[h]++) print h }' "$ALLOW_LIST"; }
# The addresses an entry's host stands for: itself, or what this host resolved a name to.
addresses_of() {
  if is_ipv4 "$1"; then echo "$1"; else awk -v n="$1" '$1 == n { print $2 }' "$RESOLVED"; fi
}

push_pins() {
  local pins=() name a
  for name in $(al_names); do for a in $(addresses_of "$name"); do pins+=("$a $name"); done; done
  guest_run "$G_PINS" ${pins[@]+"${pins[@]}"} >/dev/null || warn "could not pin the allow-list's names in the guest"
}

# ---- the firewall: what this host's kernel is given -------------------------------------
# An hourly budget as an nft limit. nft has no "in the last hour": it has a bucket that
# fills at a rate. Half the budget as the bucket, filling at half the budget an hour,
# never lets more than the budget through in any one hour. (A rate by the hour
# overflows in the kernel at a few MB, so it is written by the second.)
budget_limit() { # budget_limit <MB an hour>
  local half=$(( $1 * 500000 )) rate burst
  rate=$(( half / 3600 )); [ "$rate" -ge 1 ] || rate=1
  burst=$(( half - rate )); [ "$burst" -le 4294967295 ] || burst=4294967295
  echo "limit rate over $rate bytes/second burst $burst bytes"
}
# The table, whole, from the allow-list. closed: the allow-list and nothing else.
# build: also DNS at the build servers, the public web on 80 and 443 and time servers on
# UDP 123, for as long as the tap is in the set `window`. The element has a timeout: the kernel takes it out
# then, with or without this script. A second argument is when a window that is
# already open ends (seconds since 1970): the table is written again without moving it.
write_policy() {
  local profile="$1" ends="${2:-}" left key shown note own host port a pairs="" owns="" guard=""
  case "$UP_KBIT$UP_HOUR_MB$BUILD_MINUTES" in ""|*[!0-9]*) die "ARTEX_SBX_UP_KBIT, ARTEX_SBX_UP_HOUR_MB and ARTEX_SBX_BUILD_MINUTES are whole numbers" ;; esac
  for a in $BUILD_DNS; do is_ipv4 "$a" || die "ARTEX_SBX_BUILD_DNS: not an IPv4 address: $a"; done
  while IFS=$'\t' read -r key shown note own; do
    [ -n "$key" ] || continue
    check_entry "$key" "$shown"
    host="${key%:*}"; port="${key##*:}"
    for a in $(addresses_of "$host"); do
      is_ipv4 "$a" || die "invalid address for $host"
      pairs="$pairs$a . $port"$'\n'
      case "$own" in ""|*[!0-9]*) ;; *) owns="$owns$a $port $own"$'\n' ;; esac
    done
  done < "$ALLOW_LIST"
  pairs="$(printf '%s' "$pairs" | sort -u | awk 'NF { printf "%s%s", (n++ ? ", " : ""), $0 }')"
  [ ! -f "$FWD_OURS" ] || guard=yes
  [ -n "$ends" ] || ends=$(( $(date +%s) + BUILD_MINUTES * 60 ))
  left=$(( ends - $(date +%s) )); [ "$left" -ge 1 ] || profile=closed
  {
    echo "# Written by $CTL from the allow-list: edit that, not this."
    echo "# The kernel is given this file whole: sudo nft -f $RULES"
    echo "# mode $profile"
    [ "$profile" != build ] || echo "# until $ends"
    echo "table inet $NFT_TABLE"
    echo "delete table inet $NFT_TABLE"
    echo "table inet $NFT_TABLE {"
    echo "  # The allow-list: what the guest may reach. One address, one TCP port."
    echo "  set allowed {"
    echo "    type ipv4_addr . inet_service"
    echo "    counter"
    [ -z "$pairs" ] || echo "    elements = { $pairs }"
    echo "  }"
    echo "  # The build window is open while the tap is in here. The kernel takes it out."
    echo "  set sbx_build_window {"
    echo "    type ifname"
    echo "    flags timeout"
    [ "$profile" != build ] || echo "    elements = { \"$TAP\" timeout ${left}s }"
    echo "  }"
    echo "  set dns {"
    echo "    type ipv4_addr"
    [ "$profile" != build ] || echo "    elements = { $(echo $BUILD_DNS | sed 's/ /, /g') }"
    echo "  }"
    echo "  # Where the guest tried to go and was dropped, with how often."
    echo "  set tried {"
    echo "    type ipv4_addr . inet_service"
    echo "    size 8192"
    echo "    flags dynamic,timeout"
    echo "    timeout 1d"
    echo "    counter"
    echo "  }"
    echo "  # One bucket for each address:port the guest sends to: its hourly budget."
    echo "  set spent {"
    echo "    type ipv4_addr . inet_service"
    echo "    size 65535"
    echo "    flags dynamic,timeout"
    echo "    timeout 2h"
    echo "  }"
    echo
    echo "  # Before routing: mark what the guest sends. This host has a rule that routes"
    echo "  # nothing from the tap that is not marked, so without this table the guest's"
    echo "  # packets go nowhere beyond this host."
    echo "  chain routed {"
    echo "    type filter hook prerouting priority mangle; policy accept;"
    echo "    iifname \"$TAP\" meta mark set 0xa7e0 ct mark set 0xa7e0"
    echo "    # Answers to the guest's connections carry the mark too. The host checks an"
    echo "    # answer's source by asking how it would route a packet back, as if from the"
    echo "    # tap, and with reverse-path filtering on (most distributions) an answer"
    echo "    # without the mark meets the same rule and is dropped. src_valid_mark makes"
    echo "    # that check use the mark."
    echo "    iifname != \"$TAP\" ct mark 0xa7e0 meta mark set 0xa7e0"
    echo "  }"
    echo "  # The allow-list applies to forwarding only. A name may resolve to this host."
    echo "  chain input {"
    echo "    type filter hook input priority filter; policy accept;"
    echo "    iifname \"$TAP\" ip saddr $GUEST_IP tcp sport 22 ct state established ct direction reply accept"
    echo "    iifname \"$TAP\" goto denied"
    echo "  }"
    echo "  # Meant for anywhere else. To the guest: answers only."
    echo "  chain forward {"
    echo "    type filter hook forward priority filter; policy accept;"
    echo "    iifname \"$TAP\" goto guest"
    echo "    oifname \"$TAP\" ct state established,related accept"
    echo "    oifname \"$TAP\" counter drop"
    [ -z "$guard" ] || echo "    counter drop comment \"this host forwarded nothing before $CTL turned forwarding on, and still forwards nothing else\""
    echo "  }"
    echo "  chain leaving {"
    echo "    type nat hook postrouting priority srcnat; policy accept;"
    echo "    ip saddr $GUEST_IP oifname != \"$TAP\" masquerade"
    echo "  }"
    echo
    echo "  # Traffic from the tap to other machines."
    echo "  chain guest {"
    echo "    ip saddr != $GUEST_IP counter drop"
    echo "    ip daddr . tcp dport @allowed goto sent"
    echo "    iifname @sbx_build_window ip daddr @dns meta l4proto { tcp, udp } th dport 53 goto sent"
    echo "    iifname @sbx_build_window fib daddr type != local ip daddr != { 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 172.16.0.0/12, 192.0.0.0/24, 192.168.0.0/16, 198.18.0.0/15, 224.0.0.0/3 } tcp dport { 80, 443 } goto sent"
    echo "    iifname @sbx_build_window fib daddr type != local ip daddr != { 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 172.16.0.0/12, 192.0.0.0/24, 192.168.0.0/16, 198.18.0.0/15, 224.0.0.0/3 } udp dport 123 goto sent"
    echo "    goto denied"
    echo "  }"
    echo "  # The log has a rate of its own, so a flood cannot fill the host's disk. What is"
    echo "  # over it is still dropped and still counted in the set tried."
    echo "  chain denied {"
    echo "    limit rate 10/second burst 100 packets log prefix \"$LOG_TAG blocked: \" level info"
    echo "    meta l4proto { tcp, udp } update @tried { ip daddr . th dport } drop"
    echo "    counter drop"
    echo "  }"
    echo "  # Let through, within the sending limits. Whole packets are counted."
    echo "  chain sent {"
    [ "$UP_KBIT" = 0 ] || echo "    limit rate over $((UP_KBIT * 125)) bytes/second burst $((UP_KBIT * 125)) bytes counter drop comment \"the rate: all connections together\""
    printf '%s' "$owns" | awk '!seen[$1 " " $2]++' | while read -r a port own; do
      [ "$own" = 0 ] || echo "    ip daddr $a tcp dport $port $(budget_limit "$own") counter drop comment \"its own budget: $own MB an hour\""
      echo "    ip daddr $a tcp dport $port goto passed"
    done
    [ "$UP_HOUR_MB" = 0 ] || echo "    update @spent { ip daddr . th dport $(budget_limit "$UP_HOUR_MB") } counter drop comment \"the budget: $UP_HOUR_MB MB an hour to one address:port\""
    echo "    goto passed"
    echo "  }"
    echo "  # On its way. A new connection is logged, up to a rate; the counter has the rest."
    echo "  chain passed {"
    echo "    ct state new limit rate over 50/second burst 1000 packets counter accept comment \"let through, but too many at once to log\""
    echo "    ct state new log prefix \"$LOG_TAG allowed: \" level info"
    echo "    accept"
    echo "  }"
    echo "}"
  } > "$RULES.tmp"
  mv "$RULES.tmp" "$RULES"
}
policy_mode() {
  [ -f "$RULES" ] || { echo unset; return; }
  awk -v now="$(date +%s)" '$1 == "#" && $2 == "mode" { m = $3 } $1 == "#" && $2 == "until" { u = $3 }
    END { if (m == "build" && now < u) print "build"; else print "closed" }' "$RULES"
}
window_until() { awk '$1 == "#" && $2 == "until" { print $3; exit }' "$RULES" 2>/dev/null; }

# The tap and the table come and go together: the tap being there is what says the
# boundary is up. Only root can ask the kernel for the table itself.
boundary_there() { [ -e "/sys/class/net/$TAP" ]; }
load_rules() { root nft -f "$RULES" || die "the kernel did not take $RULES: nothing was changed"; }
# Loads the table, then makes the tap. In that order: the tap never exists without its
# rules. A host that forwards nothing has forwarding turned on, and the table then
# drops everything forwarded that is not the guest's. A host whose own iptables rules
# drop forwarded packets by default (Docker's do) gets two rules that hand the tap's
# packets on: this table still decides, since a drop in any table is final.
BOUNDARY=""
boundary_up() { # boundary_up closed|build
  [ "$BOUNDARY" != up ] || return 0
  # A guest that is there has its address in its seed, and in the host key file beside
  # it. Said before the tap is made at another one.
  local made; made="$(cut -d' ' -f1 "$KNOWN" 2>/dev/null || true)"
  [ -z "$made" ] || [ "$made" = "$GUEST_IP" ] \
    || die "this guest was made at $made, and ARTEX_SBX_SUBNET now puts it at $GUEST_IP. A guest keeps the address it was made with: set ARTEX_SBX_SUBNET=${made%.*}, or back up, destroy and restore"
  if ! boundary_there; then
    if [ "$(cat /proc/sys/net/ipv4/ip_forward 2>/dev/null)" = 0 ]; then : > "$FWD_OURS"; else rm -f "$FWD_OURS"; fi
    if [ "$(cat /proc/sys/net/ipv4/conf/all/src_valid_mark 2>/dev/null)" = 0 ]; then : > "$MARK_OURS"; else rm -f "$MARK_OURS"; fi
  fi
  write_policy "${1:-closed}"
  step "sudo: making the tap $TAP and loading table inet $NFT_TABLE"
  root bash -c 'set -e
rules="$1"; tap="$2"; address="$3"; user="$4"; pref="$5"
nft -f "$rules"
ip link show "$tap" >/dev/null 2>&1 || ip tuntap add dev "$tap" mode tap user "$user"
ip addr replace "$address" dev "$tap"
ip link set "$tap" up
sysctl -qw "net.ipv6.conf.$tap.disable_ipv6=1" 2>/dev/null || true
sysctl -qw net.ipv4.ip_forward=1
sysctl -qw net.ipv4.conf.all.src_valid_mark=1
# Preferences are shared. Leave other rules at this priority alone.
while ip rule del pref "$pref" iif "$tap" fwmark 0/0xffffffff unreachable 2>/dev/null; do :; done
ip rule add pref "$pref" iif "$tap" fwmark 0/0xffffffff unreachable
if command -v iptables >/dev/null 2>&1 && iptables -w -S FORWARD 2>/dev/null | grep -q "^-P FORWARD DROP"; then
  for way in -i -o; do
    iptables -w -C FORWARD "$way" "$tap" -m comment --comment artex-sbx -j ACCEPT 2>/dev/null \
      || iptables -w -I FORWARD 1 "$way" "$tap" -m comment --comment artex-sbx -j ACCEPT
  done
fi
if nft list table inet firewalld >/dev/null 2>&1; then
  echo "warning: firewalld is running here, and it refuses what it does not know. If the guest reaches nothing: firewall-cmd --zone=trusted --add-interface=$tap" >&2
fi' "$CTL" "$RULES" "$TAP" "$HOST_IP/30" preview-vm "$ROUTE_PREF" \
    || die "could not make the tap and load the rules: the guest is not started"
  BOUNDARY=up
}
boundary_down() {
  boundary_there || [ -f "$FWD_OURS" ] || [ -f "$MARK_OURS" ] || return 0
  step "sudo: removing the tap $TAP and table inet $NFT_TABLE"
  root bash -c 'tap="$1"; table="$2"; pref="$3"; ours="$4"; mark="$5"
ip link del "$tap" 2>/dev/null
nft delete table inet "$table" 2>/dev/null
while ip rule del pref "$pref" iif "$tap" fwmark 0/0xffffffff unreachable 2>/dev/null; do :; done
if command -v iptables >/dev/null 2>&1; then
  for way in -i -o; do
    while iptables -w -D FORWARD "$way" "$tap" -m comment --comment artex-sbx -j ACCEPT 2>/dev/null; do :; done
  done
fi
[ "$ours" != yes ] || sysctl -qw net.ipv4.ip_forward=0
[ "$mark" != yes ] || sysctl -qw net.ipv4.conf.all.src_valid_mark=0
! ip link show "$tap" >/dev/null 2>&1' "$CTL" "$TAP" "$NFT_TABLE" "$ROUTE_PREF" "$([ -f "$FWD_OURS" ] && echo yes || echo no)" "$([ -f "$MARK_OURS" ] && echo yes || echo no)" \
    || die "could not remove the tap $TAP"
  rm -f "$FWD_OURS" "$MARK_OURS"
  BOUNDARY=""
}

# Looks the allow-list's names up on this host. A name with no address opens nothing.
resolve_names() {
  local names name
  names="$(al_names)"
  : > "$RESOLVED.tmp"
  for name in $names; do
    getent ahostsv4 "$name" 2>/dev/null | awk -v n="$name" '!seen[$1]++ { print n, $1 }' >> "$RESOLVED.tmp" || true
  done
  mv "$RESOLVED.tmp" "$RESOLVED"
  for name in $names; do
    [ -n "$(addresses_of "$name")" ] || warn "this host has no IPv4 address for $name: its entries open nothing until it does (network-allow-list apply)"
  done
}
# The allow-list, to the kernel (one step: there is no moment with half of each) and
# its names to the guest.
apply_allow_list() {
  local name
  resolve_names
  for name in $(al_names); do
    [ -z "$(addresses_of "$name")" ] || info "$name is $(addresses_of "$name" | awk '{ printf "%s%s", (n++ ? " and " : ""), $0 }') from this host"
  done
  # A build may be running in another terminal: its window stays as it is, to the
  # second it was going to end at. Closing it here would fail that build halfway.
  if [ "$(policy_mode)" = build ] && boundary_there; then
    info "a build window is open: it stays open, and ends when it was going to"
    write_policy build "$(window_until)"
  else
    write_policy closed
  fi
  if boundary_there; then
    info "sudo: loading table inet $NFT_TABLE"
    load_rules
  fi
  if guest_answers; then
    push_pins
    [ -z "$(al_names)" ] || info "pinned $(al_names | awk '{ printf "%s%s", (n++ ? ", " : ""), $0 }') in the guest"
  fi
}
al_told() {
  case "$1" in
    added)   boundary_there && info "the firewall has it" || info "the firewall is not loaded: $CTL up loads it with this list" ;;
    removed) boundary_there && info "the firewall has it: what the guest sends there is dropped from now" || info "the firewall is not loaded" ;;
    applied) echo "applied ($(al_count) entries)$(boundary_there || echo "; the firewall is not loaded: $CTL up")" ;;
  esac
}
al_show() {
  boundary_there || die "the firewall is not loaded: $CTL up"
  echo "table inet $NFT_TABLE, as this host's kernel has it loaded (counters since it was last loaded):"
  echo
  root nft list table inet "$NFT_TABLE" || die "the tap $TAP is there but table inet $NFT_TABLE is not: $CTL up"
}
# The kernel's log, from every boot the journal still has. Arguments go to journalctl.
kernel_log() { root journalctl -q --no-pager -o short-iso _TRANSPORT=kernel "$@"; }
# The table's lines in it, as: time, allowed or blocked, protocol, address:port. An ICMP
# error quotes another packet's header in brackets, which the guest can make up: only
# what comes before a bracket is read.
connection_lines() {
  local head="^([^ ]+) .*kernel: (\\[[^]]*\\] )?$LOG_TAG (allowed|blocked): IN=$TAP OUT=[^ ]* (MAC=[^ ]* )?SRC=[^ ]+ DST=([^ ]+) [^[]*"
  sed -u -nE \
    -e "s/${head}PROTO=(TCP|UDP) SPT=[0-9]+ DPT=([0-9]+) .*/\\1  \\3  \\6  \\5:\\7/p;t" \
    -e "s/${head}PROTO=([^ ]+).*/\\1  \\3  \\6  \\5/p"
}
show_connections() { # show_connections <lines> <follow>
  have journalctl || die "this reads the kernel's log with journalctl, which is not here. The lines are in the kernel's log, marked $LOG_TAG: sudo dmesg"
  local out
  out="$(kernel_log | connection_lines | tail -n "$1")" || die "could not read the kernel's log"
  if [ -n "$out" ]; then printf '%s\n' "$out"
  elif [ "$2" != yes ]; then echo "no connection is in the kernel's log"; fi
  [ "$2" != yes ] || kernel_log -f -n 0 | connection_lines
}
al_test_ready() { boundary_there || warn "the firewall is not loaded: everything will be blocked ($CTL up)"; }

port_free() { ! (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }

fetch_image() {
  matches() { echo "$IMAGE_SHA256  $1" | shasum -a 256 -c - >/dev/null 2>&1; }
  if [ ! -f "$IMAGE_FILE" ]; then
    step "the guest image: downloading ${IMAGE_URL##*/}"
    curl -fL --proto '=https' --retry 5 --retry-delay 3 -C - -o "$IMAGE_FILE.part" "$IMAGE_URL" || die "could not download the image"
    mv "$IMAGE_FILE.part" "$IMAGE_FILE"
  fi
  matches "$IMAGE_FILE" || die "$IMAGE_FILE does not have the pinned checksum"
}


qemu_pid() {
  local pid; pid="$(cat "$QEMU_PID" 2>/dev/null || true)"
  case "$pid" in ""|*[!0-9]*) return 1 ;; esac
  # The same pid may be another program by now.
  tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep -qF "$DISK" || return 1
  echo "$pid"
}
vm_state() {
  [ -f "$DISK" ] || { echo absent; return 0; }
  if qemu_pid >/dev/null; then echo running; else echo stopped; fi
}
guest_answers() { [ "$(vm_state)" = running ] && gssh true </dev/null 2>/dev/null; }
need_guest() {
  [ -f "$DISK" ] || die "there is no guest yet. Run: $CTL up"
  guest_answers || die "the guest does not answer. Run: $CTL up"
}

# The guest's first-boot settings, as a cloud-init disk: its user and this host's key
# for it, its own host key (so the first ssh already knows whom it is talking to), and
# its one card with a fixed address and no DNS server.
make_seed() {
  local dir; dir="$(mktemp -d)" || die "mktemp"
  rm -f "$KEY" "$KEY.pub"
  ssh-keygen -q -t ed25519 -N "" -C "$CTL" -f "$KEY" </dev/null || die "could not make the ssh key"
  ssh-keygen -q -t ed25519 -N "" -C "$NAME" -f "$dir/host" </dev/null || die "could not make the guest's host key"
  echo "$GUEST_IP $(cut -d' ' -f1,2 "$dir/host.pub")" > "$KNOWN"
  {
    echo "#cloud-config"
    echo "hostname: $NAME"
    echo "manage_etc_hosts: localhost"
    echo "users:"
    echo "  - name: $GUEST_USER"
    echo "    shell: /bin/bash"
    echo "    lock_passwd: true"
    echo "    sudo: \"ALL=(ALL) NOPASSWD:ALL\""
    echo "    ssh_authorized_keys:"
    echo "      - $(cat "$KEY.pub")"
    echo "ssh_pwauth: false"
    echo "ssh_deletekeys: true"
    echo "ssh_genkeytypes: [ed25519]"
    echo "ssh_keys:"
    echo "  ed25519_private: |"
    sed 's/^/    /' "$dir/host"
    echo "  ed25519_public: $(cat "$dir/host.pub")"
    echo "package_update: false"
    echo "package_upgrade: false"
  } > "$dir/user-data"
  printf 'instance-id: %s-%s\nlocal-hostname: %s\n' "$NAME" "$(now)" "$NAME" > "$dir/meta-data"
  cat > "$dir/network-config" <<EOF
version: 2
ethernets:
  eth0:
    match:
      macaddress: "$GUEST_MAC"
    set-name: eth0
    dhcp4: false
    dhcp6: false
    accept-ra: false
    link-local: []
    addresses: [$GUEST_IP/30]
    routes:
      - to: default
        via: $HOST_IP
EOF
  rm -f "$SEED"
  ( cd "$dir" && umask 077
    if have genisoimage; then genisoimage -quiet -output "$SEED" -volid cidata -joliet -rock user-data meta-data network-config
    elif have mkisofs; then mkisofs -quiet -output "$SEED" -volid cidata -joliet -rock user-data meta-data network-config
    elif have xorriso; then xorriso -as mkisofs -quiet -o "$SEED" -V cidata -J -R user-data meta-data network-config
    else cloud-localds --network-config=network-config "$SEED" user-data meta-data
    fi ) >> "$QEMU_LOG" 2>&1 || { rm -rf "$dir"; die "could not make $SEED (see $QEMU_LOG)"; }
  rm -rf "$dir"
}
make_guest() {
  fetch_image
  step "making the guest: $MEMORY_MB MB, $CPUS processors, $DISK_GB GB (QEMU with KVM)"
  rm -f "$DISK.part"
  qemu-img convert -O qcow2 "$IMAGE_FILE" "$DISK.part" >> "$QEMU_LOG" 2>&1 \
    && qemu-img resize "$DISK.part" "${DISK_GB}G" >> "$QEMU_LOG" 2>&1 \
    || die "could not make the guest's disk (see $QEMU_LOG)"
  make_seed
  chmod 600 "$DISK.part"
  mv "$DISK.part" "$DISK"
}

# Starts the guest: QEMU, as you, with the tap as its one network card. The tap and
# the table are there first: boundary_up is never skipped on the way here.
start_guest() {
  boundary_there || die "the tap $TAP is not there: the guest is not started without it"
  case "$(vm_state)" in
    running) ;;
    stopped)
      step "starting the guest"
      rm -f "$QEMU_PID"
      runuser -u preview-vm -- qemu-system-x86_64 -name "$NAME" -machine q35,accel=kvm -cpu host -smp "$CPUS" -m "$MEMORY_MB" \
        -nodefaults -display none -serial "file:$CONSOLE" -device virtio-rng-pci \
        -drive "file=$DISK,if=virtio,format=qcow2,discard=unmap" \
        -drive "file=$SEED,if=virtio,format=raw,readonly=on" \
        -netdev "tap,id=net0,ifname=$TAP,script=no,downscript=no" \
        -device "virtio-net-pci,netdev=net0,mac=$GUEST_MAC" \
        -daemonize -pidfile "$QEMU_PID" >> "$QEMU_LOG" 2>&1 || die "QEMU did not start (see $QEMU_LOG)"
      qemu_pid >/dev/null || die "QEMU did not stay up (see $QEMU_LOG)"
      ;;
    absent) die "there is no guest: run $CTL setup" ;;
  esac
  local i
  for i in $(seq 1 120); do
    gssh true </dev/null 2>/dev/null && return 0
    qemu_pid >/dev/null || die "QEMU stopped (see $QEMU_LOG and $CONSOLE)"
    sleep 2
  done
  die "cannot log in to the guest at $GUEST_IP (its console is in $CONSOLE)"
}
stop_guest() {
  local pid i
  pid="$(qemu_pid)" || { rm -f "$QEMU_PID"; return 0; }
  gssh "sudo -n poweroff" </dev/null >/dev/null 2>&1 || true
  for i in $(seq 1 45); do kill -0 "$pid" 2>/dev/null || break; sleep 2; done
  if kill -0 "$pid" 2>/dev/null; then
    warn "the guest did not shut down by itself: stopping QEMU"
    kill "$pid" 2>/dev/null || true
    for i in 1 2 3 4 5; do kill -0 "$pid" 2>/dev/null || break; sleep 1; done
    kill -9 "$pid" 2>/dev/null || true
  fi
  rm -f "$QEMU_PID"
}

WINDOW=closed
open_window() {
  step "opening the firewall for the build: DNS at $BUILD_DNS, the public web and time servers, for $BUILD_MINUTES minutes at most"
  WINDOW=open
  trap 'close_window' EXIT
  trap 'exit 130' INT TERM
  write_policy build
  load_rules
  hold_sudo
  guest_run "$G_DNS_OPEN" "$BUILD_DNS" || die "the guest has no way out with the window open"
  guest_run "$G_TIME_SYNC" || warn "could not sync the guest's clock"
}
close_window() {
  [ "$WINDOW" = open ] || return 0
  WINDOW=closed
  trap - EXIT
  drop_sudo
  write_policy closed
  if ! root nft -f "$RULES"; then
    guest_run "$G_WINDOW_CLOSE" >/dev/null 2>&1 || true
    die "could not close the build window. ARTEX will stay stopped. Run $CTL network-allow-list apply or wait for the kernel timeout before trying again."
  fi
  step "the firewall is closed again"
  guest_run "$G_WINDOW_CLOSE" >/dev/null 2>&1 || true
}

push_env() { # says env=changed or env=same
  gssh 'umask 077; cat > "$HOME/.artex-env.user"' < "$ENV_FILE" || die "could not copy artex.env into the guest"
  guest_run "$G_ENV" "$ARTEX_REF" "$ARTEX_COMMIT" | value env
}


PORTS="$STATE/tunnel.ports"
tunnel_alive() { [ -S "$TUNNEL" ] && ssh -o ControlPath="$TUNNEL" -O check tunnel >/dev/null 2>&1; }
start_tunnel() {
  tunnel_alive && return 0
  rm -f "$TUNNEL" "$PORTS"
  [ "${#TUNNEL}" -le 100 ] || die "$TUNNEL is too long a path for a unix socket: set ARTEX_SBX_STATE to a shorter directory"
  local web proxy try
  for try in 0 1 2 3 4 5 6 7; do
    web=$((WEB_PORT + 2 * try)); proxy=$((PROXY_PORT + 2 * try))
    port_free "$web" && port_free "$proxy" || continue
    if ssh "${GOPTS[@]}" -o ControlMaster=yes -o ControlPath="$TUNNEL" -o ControlPersist=no \
        -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 -f -N \
        -L "$BIND:$web:127.0.0.1:$WEB_PORT" -L "$BIND:$proxy:127.0.0.1:$PROXY_PORT" \
        "$GUEST_USER@$GUEST_IP" 2>/dev/null; then
      echo "$web $proxy" > "$PORTS"
      [ "$try" -eq 0 ] || [ -n "${ARTEX_SBX_VIA:-}" ] || warn "ports $WEB_PORT and $PROXY_PORT are taken on this host: ARTEX is on $web and $proxy"
      return 0
    fi
  done
  warn "could not open the tunnel: ports $WEB_PORT to $((PROXY_PORT + 14)) are taken here, or ssh to the guest failed"
  return 1
}

stop_tunnel() {
  [ -S "$TUNNEL" ] && ssh -o ControlPath="$TUNNEL" -O exit tunnel >/dev/null 2>&1
  rm -f "$TUNNEL" "$PORTS"
}
tunnel_port() { # tunnel_port web|proxy
  local web=$WEB_PORT proxy=$PROXY_PORT
  [ -f "$PORTS" ] && read -r web proxy < "$PORTS"
  # Run from another machine (--host): the pair that machine listens on is the one to print.
  [ -z "${ARTEX_SBX_VIA:-}" ] || read -r web proxy <<< "$ARTEX_SBX_VIA"
  [ "$1" = web ] && echo "$web" || echo "$proxy"
}
web_url() { echo "http://$( [ "$BIND" = 0.0.0.0 ] && echo 127.0.0.1 || echo "$BIND"):$(tunnel_port web)"; }

