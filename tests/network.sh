#!/usr/bin/env bash
# Real policy generation and command dispatch with fake Linux/guest I/O.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
if [[ $# -eq 0 ]]; then
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  cd "$tmp"
  bash "$here/tests/network.sh" suite
  exit
fi

export ARTEX_SBX_STATE="$PWD/state"
# shellcheck source=host/sandbox.sh
source "$here/host/sandbox.sh"
# shellcheck source=host/network.sh
source "$here/host/network.sh"

flock() { :; }
boundary_there() { return 0; }
need_guest() { :; }
root() { "$@"; }
tunnel_alive() { return 0; }
docker() { echo true; }
curl() {
  case "$*" in
    */api/ready) echo '{"ready":true}' ;;
    */api/preview-write-check) echo 403 ;;
    */health) return 0 ;;
    *) return 1 ;;
  esac
}
getent() {
  [[ "$1" == ahostsv4 && "$2" == example.com ]] || return 1
  cat addresses
}
guest_run() {
  if [[ "$1" == "$G_PINS" ]]; then
    if [[ -f fail_pins ]]; then rm fail_pins; return 1; fi
    shift
    printf '%s\n' "$@" >pins
  elif [[ "$1" == "$G_REACH" ]]; then
    shift
    printf '%s\n' "$@" >targets
    cat replies
  elif [[ "$1" == *"compose ps"* ]]; then
    return 0
  else
    return 1
  fi
}
if ! sed --version >/dev/null 2>&1; then
  sed() { [[ "$1" != -u ]] || shift; command sed "$@"; }
fi
journalctl() { [[ ! -f no_journal ]] && cat journal; }
nft() {
  case "$1" in
    -f)
      [[ ! -f reject ]] || return 1
      cp "$2" live
      ;;
    -j)
      [[ "$*" == "-j list set inet artex_sandbox sbx_build_window" ]]
      cat window
      ;;
    -jn)
      [[ "$*" == "-jn list set inet artex_sandbox allowed" ]]
      sed -n '/set allowed {/,/^  }/s/^    elements = { \(.*\) }$/\1/p' live |
        jq -R '{nftables:[{set:{name:"allowed", elem: (split(", ") |
          map(split(" . ") | {elem:{val:{concat:[.[0], (.[1]|tonumber)]},counter:{packets:7}}}) | reverse)}}]}'
      ;;
    list) cat live ;;
    *) return 1 ;;
  esac
}

# Use separate bash processes to preserve errexit in failures under test.
if [[ "$1" == request ]]; then
  shift
  network_request preview 4102444800 "$(cat approved)" "$@"
  exit
fi
if [[ "$1" == initial ]]; then boundary_check initial; exit; fi
if [[ "$1" == link ]]; then preview_link "$(cat approved)"; exit; fi
run() {
  bash "$here/tests/network.sh" request "$@" >reply || { cat reply; return 1; }
  if grep -q '^policy-sha256=' reply; then
    sed -n 's/^policy-sha256=//p' reply >approved
    [[ "$(cat approved)" == "$(policy_hash)" ]]
  fi
  grep -v '^policy-sha256=' reply || :
}
reject() {
  local message="$1"
  shift
  if run "$@" >output 2>&1; then echo "Unexpected success: $*"; exit 1; fi
  grep -Fq "$message" output || { cat output; exit 1; }
}

init_state
printf '%s\thttp://%s\tprivate-model\n' "$GATEWAY" "$GATEWAY" >"$ALLOW_LIST"
# Time servers are reachable through the build window only, never on private addresses.
write_policy build
grep 'udp dport 123' "$RULES" | grep -F 'iifname @sbx_build_window' | grep -Fq '10.0.0.0/8'
[[ "$(grep -c 'udp dport 123' "$RULES")" == 1 ]]
grep -Fq 'elements = { "artex0" timeout' "$RULES"
write_policy closed
if grep -Fq 'elements = { "artex0" timeout' "$RULES"; then echo "closed policy opens the build window"; exit 1; fi
nft -f "$RULES"
echo initial >approved
echo ready >stage
echo sealed >guest.state
echo '{"label":"preview"}' >preview.json
echo '{"nftables":[{"set":{"name":"sbx_build_window"}}]}' >window
echo '203.0.113.1 STREAM' >addresses
boundary_check initial
run list | grep -q private-model
run show | grep -q '10.242.169.3 . 4000'
# Each accepted packet passes the logging chain, and nothing is accepted before it.
grep -Fq 'log prefix "artex-sbx allowed: "' live
grep -Fq 'log prefix "artex-sbx blocked: "' live
[[ "$(sed -n '/chain sent {/,/^  }/p' live | grep -c accept)" == 0 ]]
[[ "$(grep -c 'goto passed' live)" == 1 ]]
: >journal
[[ "$(run connections 40)" == "no connection is in the kernel's log" ]]
at='2026-12-23T10:00:00+0000 vm kernel: artex-sbx'
cat >journal <<JOURNAL
2026-12-23T10:00:00+0000 vm kernel: usb 1-1: new device
$at allowed: IN=artex0 OUT=br0 MAC=52:54 SRC=192.168.161.1 DST=10.242.169.3 LEN=60 PROTO=TCP SPT=40000 DPT=4000 WINDOW=64240 SYN
$at blocked: IN=artex0 OUT=eth0 MAC=52:54 SRC=192.168.161.1 DST=9.9.9.9 LEN=60 PROTO=ICMP TYPE=3 CODE=3 [SRC=1.1.1.1 DST=10.0.0.5 PROTO=TCP SPT=1 DPT=443 ]
JOURNAL
run connections 40 >output
diff output - <<'LINES'
2026-12-23T10:00:00+0000  allowed  TCP  10.242.169.3:4000
2026-12-23T10:00:00+0000  blocked  ICMP  9.9.9.9
LINES
[[ "$(run connections 1)" == *'blocked  ICMP  9.9.9.9' ]]
reject 'invalid number' connections 0
touch no_journal
reject 'could not read' connections 40
rm no_journal
cp "$RULES" logging
grep -v 'log prefix' logging >"$RULES"
reject 'older client' connections 40
cp logging "$RULES"
reject 'is required' rm "tcp://$GATEWAY"
reject 'not on the allow-list' budget https://example.com 100
reject 'public IPv4' add 10.242.168.2:8080
reject 'public IPv4' add 10.242.169.3:8080
reject 'no wildcards' add 'https://*.example.com'
reject 'not a port' add 'example.com:65536'
run add https://EXAMPLE.com/path "our app"
run list | grep -Eq 'example.com:443 .*our app'
grep -Fq '203.0.113.1 example.com' pins
run add example.com:443 ignored
[[ "$(al_count)" == 2 ]]
run budget https://example.com 50
grep -Fq 'its own budget: 50 MB' live
run list | grep -Fq '50 MB/h'
run budget example.com:443 none
run list | grep -q 'none .*our app'
run budget example.com:443 default
run list | grep -q 'default .*our app'
[[ "$(bash "$here/tests/network.sh" link)" == 8787 ]]
if bash "$here/tests/network.sh" initial >output 2>&1; then exit 1; fi
grep -Fq 'only the private gateway' output

printf '203.0.113.2 STREAM\n203.0.113.3 STREAM\n' >addresses
run apply
grep -Fq '203.0.113.2 . 443, 203.0.113.3 . 443' live
grep -Fq '203.0.113.3 example.com' pins
printf 'open %s\nopen example.com:443\nblocked 1.1.1.1:443\n' "$GATEWAY" >replies
run test
[[ "$(wc -l < targets)" -eq 3 ]]
echo 'open example.com:443' >replies
run test https://example.com
reject 'incomplete' test https://example.com "$GATEWAY"
reject 'unexpected' test "$GATEWAY"
echo 'blocked example.com:443' >replies
reject 'unreachable' test https://example.com

cp live previous
echo '169.254.169.254 STREAM' >>addresses
reject 'public IPv4' apply
cmp live previous
echo '203.0.113.4 STREAM' >addresses
touch reject
reject 'kernel rejected' rm example.com:443
rm reject
cmp live previous
touch fail_pins
reject 'restoring' rm example.com:443
cmp live previous
cmp live "$RULES"
grep -Fq '203.0.113.3 example.com' pins
[[ "$(al_count)" == 2 ]]

cp "$ALLOW_LIST" original
sed 's/our app/changed elsewhere/' original >"$ALLOW_LIST"
reject 'approved policy' apply
if bash "$here/tests/network.sh" link >output 2>&1; then exit 1; fi
grep -q 'approved policy' output
cp original "$ALLOW_LIST"
sed 's/203.0.113.2/203.0.113.9/g' previous >live
reject 'differ' apply
cp previous live
echo '{"nftables":[{"set":{"name":"sbx_build_window","elem":["artex0"]}}]}' >window
reject 'build window' apply
if bash "$here/tests/network.sh" link >output 2>&1; then exit 1; fi
grep -q 'build window' output
echo '{"nftables":[{"set":{"name":"sbx_build_window"}}]}' >window
run rm https://example.com
boundary_check initial
[[ "$(al_count)" == 1 ]]
echo building >stage
reject 'not ready' list
echo ready >stage
echo '{"label":"wrong"}' >preview.json
reject 'identity mismatch' show
echo "Network allow-list checks passed."
