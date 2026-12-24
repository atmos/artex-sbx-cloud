#!/usr/bin/env bash
# Run the rental wipe on a scratch directory with fake system tools.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
export ARTEX_CLOUD_WIPE_ROOT="$tmp/host"
# shellcheck source=host/wipe.sh
source "$here/host/wipe.sh"

flock() { :; }
systemctl() { echo "systemctl $*" >>calls; }
pkill() { echo "pkill $*" >>calls; }
docker() { echo "docker $*" >>calls; [[ "$1" != ps ]] || echo abc; }
swapon() { :; }
sync() { :; }
fstrim() { echo "fstrim $*" >>calls; }
wipe_mounts() { echo "$ARTEX_CLOUD_WIPE_ROOT"; }
wipe_free() { cat free; }
dd() {
  local arg
  for arg in "$@"; do [[ "$arg" != of=* ]] || echo zeros >"${arg#of=}"; done
  echo "fill" >>calls
  return 1   # a full disk
}
# find runs shred as a program, so this fake is one too.
mkdir bin
cat >bin/shred <<'SH'
#!/usr/bin/env bash
[[ ! -f "$FAIL_SHRED" ]] || exit 1
for arg in "$@"; do [[ ! -f "$arg" ]] || { echo "shred ${arg#"$ARTEX_CLOUD_WIPE_ROOT"}" >>"$CALLS"; rm "$arg"; }; done
SH
chmod +x bin/shred
export PATH="$tmp/bin:$PATH" CALLS="$tmp/calls" FAIL_SHRED="$tmp/fail_shred"

fail() { echo "FAIL: $*" >&2; exit 1; }
fresh() {
  rm -rf host calls fail_shred
  : >calls
  echo 1000 >free
  mkdir -p host/{etc,run,data/model-data,root/artex-cloud/gateway} \
    host/var/{log/journal,lib/artex-preview,lib/artex-preview-vm,lib/docker/overlay2,tmp/artex-cloud}
  echo 'CONTAINER_ID="C.42"' >host/etc/environment
  local f
  for f in root/artex-cloud/{stage,inputs,deadline,wipe.sh,gateway/guest.key} var/lib/artex-preview/ssh.key \
    var/lib/artex-preview-vm/guest.qcow2 var/tmp/artex-cloud/model.key data/model-data/model.gguf \
    var/lib/docker/overlay2/layer var/log/journal/kernel var/log/syslog; do
    echo secret >"host/$f"
  done
}
left() { (cd host && find . -type f ! -path './run/*' | sort | xargs); }
kept="./etc/environment ./root/artex-cloud/deadline ./root/artex-cloud/wipe.sh"

fresh
[[ "$(wipe_host 42)" == wiped ]] || fail "wipe did not finish"
[[ "$(left)" == "$kept" ]] || fail "wrong files left: $(left)"
grep -q '^shred /var/lib/artex-preview-vm/guest.qcow2$' calls || fail "guest disk not overwritten in place"
grep -q '^docker rm -f abc$' calls || fail "containers not removed"
[[ "$(grep -c '^fill$' calls)" == 2 ]] || fail "free space not filled"
[[ "$(sed -n '/^shred/=' calls | tail -1)" -lt "$(sed -n '/^fill/=' calls | head -1)" ]] || fail "filled before deleting"
# Already done, so a second destroy does not fill the disk again.
: >calls
[[ "$(wipe_host 42)" == empty && ! -s calls ]] || fail "finished wipe repeated"

fresh
for id in 4 43 "" "42|x"; do
  if (wipe_host "$id") >/dev/null; then fail "accepted instance '$id'"; fi
done
[[ -s host/root/artex-cloud/inputs && ! -s calls ]] || fail "touched another host"

# Failures are reported, keep the deadline and leave the wipe to be resumed.
fresh
echo $((1 << 30)) >free
if out="$(wipe_host 42)"; then fail "accepted a partial fill"; fi
[[ "$out" == "could not overwrite all free space"* ]] || fail "unexpected message: $out"
[[ -e host/root/artex-cloud/wiping && -s host/root/artex-cloud/deadline ]] || fail "lost the deadline or marker"
[[ ! -e host/.artex-cloud-wipe && ! -e host/.artex-cloud-wipe.tail ]] || fail "left the disk full"
echo 1000 >free
[[ "$(wipe_host 42)" == wiped && "$(left)" == "$kept" ]] || fail "wipe did not resume"

fresh
: >fail_shred
if out="$(wipe_host 42)"; then fail "accepted a failed overwrite"; fi
[[ "$out" == "could not overwrite the private files" ]] || fail "unexpected message: $out"
echo "wipe tests passed"
