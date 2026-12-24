#!/usr/bin/env bash
# Shared by bootstrap and the client over pinned SSH, including on older rentals.
set -euo pipefail
network_init() {
  cd /root/artex-cloud
  umask 077
  export ARTEX_SBX_STATE=/var/lib/artex-preview
  export ARTEX_SBX_BUILD_MINUTES=60
  # shellcheck source=host/sandbox.sh
  source ./sandbox.sh
}

check() {
  boundary_check "${1:-initial}"
  [[ "$(docker inspect -f '{{.State.Running}}' artex-cloud-gateway)" == true ]]
  curl -fsS -m 4 -o /dev/null http://127.0.0.1:18080/health
  guest_run 'cd "$APP" && test "$(d compose ps --services --status running | sort | xargs)" = "artex postgres"'
  tunnel_alive || start_tunnel
  curl -fsS -m 4 "$(web_url)/api/ready" | jq -e '.ready == true' >/dev/null
  [[ "$(curl -sS -o /dev/null -m 5 -w '%{http_code}' -X POST "$(web_url)/api/preview-write-check")" == 403 ]]
}

preview_link() {
  [[ "$(cat stage)" == ready ]]
  check "${1:-initial}" >/dev/null
  tunnel_port web
}

GATEWAY=10.242.169.3:4000

# Use the same non-public ranges excluded by the build window. Apply this
# check to every DNS answer as well as literal addresses, before loading nft.
check_address() {
  is_ipv4 "$1" || die "invalid IPv4 address for $2"
  case "$1" in
    0.*|10.*|100.6[4-9].*|100.[7-9][0-9].*|100.1[01][0-9].*|100.12[0-7].*|127.*|169.254.*|\
    172.1[6-9].*|172.2[0-9].*|172.3[01].*|192.0.0.*|192.168.*|198.1[89].*|22[4-9].*|2[3-5][0-9].*)
      die "the cloud preview requires a public IPv4 destination for $2 ($1)" ;;
  esac
}

expected_pairs() {
  local key shown addr host port
  [[ -f "$RESOLVED" ]] || die "missing saved DNS answers"
  al_has "$GATEWAY" || die "missing private model gateway"
  while IFS=$'\t' read -r key shown _; do
    check_entry "$key" "$shown"
    host="${key%:*}"; port="${key##*:}"
    for addr in $(addresses_of "$host"); do
      [[ "$key" == "$GATEWAY" ]] || check_address "$addr" "$key"
      echo "$addr:$port"
    done
  done <"$ALLOW_LIST"
}

# Hash contents only. The candidate files move out of their staging directory
# after verification. The Mac keeps the fingerprint with this rental.
policy_hash() {
  shasum -a 256 "$ALLOW_LIST" "$RESOLVED" "$RULES" | cut -d' ' -f1 |
    shasum -a 256 | cut -d' ' -f1
}

# Compare numeric pairs, ignoring counters, ordering and shared DNS answers.
# A fresh panel must have exactly one destination before it receives any key.
boundary_check() {
  local expected actual
  boundary_there && grep -Fxq '# mode closed' "$RULES" || die "guest firewall is not closed"
  nft -j list set inet "$NFT_TABLE" sbx_build_window |
    jq -e '[.nftables[].set? | select(.name == "sbx_build_window") | (.elem // [])] == [[]]' >/dev/null ||
    die "guest build window open or unavailable"
  expected="$(expected_pairs | sort -u)" || die "invalid saved network policy"
  if [[ "$1" == initial ]]; then
    [[ "$(al_count)" == 1 && "$expected" == "$GATEWAY" && ! -s "$RESOLVED" ]] ||
      die "expected only the private gateway at startup"
  else
    [[ "$(policy_hash)" == "$1" ]] || die "saved network policy differs from the Mac's approved policy"
  fi
  actual="$(nft -jn list set inet "$NFT_TABLE" allowed |
    jq -er '.nftables[].set? | select(.name == "allowed") | .elem[] |
      (.elem.val // .).concat | if length == 2 then join(":") else error("invalid pair") end' |
    sort -u)" || die "cannot read live guest destinations"
  [[ "$actual" == "$expected" ]] || die "live guest destinations differ from the saved allow-list"
}

network_request() {
  local label="$1" deadline="$2" approved="$3" action="$4"
  shift 4
  [[ "$(cat stage)" == ready && "$(cat guest.state)" == sealed ]] || die "preview is not ready"
  [[ "$(jq -er '.label' preview.json)" == "$label" ]] || die "preview identity mismatch"
  [[ "$(date +%s)" -lt "$deadline" ]] || die "rental deadline reached"
  exec 9<"$STATE"
  flock -n 9 || die "another network operation is in progress"
  case "$action" in
    list)
      awk -F'\t' 'BEGIN {
        printf "%-34s %-28s %-14s %s\n", "Endpoint", "TCP destination", "Upload", "Note"
      } {
        budget = $4 == "" || $4 == "-" ? "default" : ($4 == 0 ? "none" : $4 " MB/h")
        printf "%-34s %-28s %-14s %s\n", $2, $1, budget, $3
      }' "$ALLOW_LIST"
      ;;
    show) al_show ;;
    connections) connection_log "$1" ;;
    test) boundary_check "$approved"; network_test "$@" ;;
    add|rm|budget|apply) boundary_check "$approved"; network_edit "$action" "$@" ;;
    *) die "unknown network-allow-list operation" ;;
  esac
}

# The rules and the log reader come from the rental's own sandbox.sh. A rental
# started before they existed records nothing, which is not an empty log.
connection_log() {
  [[ "$1" =~ ^[1-9][0-9]{0,4}$ ]] || die "invalid number of lines"
  if ! declare -F show_connections >/dev/null || ! grep -Fq "log prefix \"$LOG_TAG " "$RULES"; then
    die "this rental started with an older client and does not log connections. A new rental will"
  fi
  show_connections "$1" no
}

# Adapted from artex-sbx's G_REACH and cmd_allow_list (MIT, see LICENSE).
# Probe from inside the guest, then require one ordered response per target.
G_REACH='python3 - "$@" <<"PYEOF"
import concurrent.futures, socket, sys
def reach(to):
    host, port = to.rsplit(":", 1)
    try:
        socket.create_connection((host, int(port)), timeout=6).close()
        return "open"
    except OSError:
        return "blocked"
with concurrent.futures.ThreadPoolExecutor(max_workers=12) as pool:
    for to, verdict in zip(sys.argv[1:], pool.map(reach, sys.argv[1:])):
        print(verdict, to)
PYEOF
'

network_test() {
  local targets=() key to results verdict i=0 bad=0
  need_guest
  if [[ $# -gt 0 ]]; then
    for to in "$@"; do
      parse_endpoint "$to"
      targets+=("$EP_HOST:$EP_PORT")
    done
  else
    while IFS=$'\t' read -r key _; do targets+=("$key"); done <"$ALLOW_LIST"
    for to in 1.1.1.1:443 9.9.9.9:443 8.8.8.8:443 208.67.222.222:443; do
      al_covers "$to" || { targets+=("$to"); break; }
    done
  fi
  results="$(guest_run "$G_REACH" "${targets[@]}")" || die "could not run the guest connection test"
  while read -r verdict to; do
    [[ "$to" == "${targets[$i]:-}" && -n "$to" ]] || die "unexpected connection test result"
    case "$verdict" in
      open) al_covers "$to" || { verdict="OPEN (unexpected)"; bad=1; } ;;
      blocked) if al_covers "$to"; then verdict="blocked (allowed but unreachable)"; bad=1; fi ;;
      *) die "invalid connection test result" ;;
    esac
    printf '%-9s %s\n' "$verdict" "$to"
    i=$((i + 1))
  done <<< "$results"
  [[ "$i" == "${#targets[@]}" ]] || die "incomplete connection test results"
  return "$bad"
}

edit_entry() {
  local action="$1" key limit
  [[ "$action" != apply ]] || return 0
  parse_endpoint "$2"
  key="$EP_HOST:$EP_PORT"
  case "$action" in
    add)
      if al_has "$key"; then
        echo "Already allowed: $key"
        return 0
      fi
      printf '%s\t%s\t%s\n' "$key" "$EP_SHOWN" "${3:--}" >>"$ALLOW_LIST"
      ;;
    rm)
      [[ "$key" != "$GATEWAY" ]] || die "the private model gateway is required"
      al_has "$key" || die "not on the allow-list: $key"
      awk -F'\t' -v k="$key" '$1 != k' "$ALLOW_LIST" >"$ALLOW_LIST.new"
      mv "$ALLOW_LIST.new" "$ALLOW_LIST"
      ;;
    budget)
      al_has "$key" || die "not on the allow-list: $key"
      case "$3" in
        default) limit=- ;;
        none) limit=0 ;;
        *)
          [[ "$3" =~ ^[0-9]{1,10}$ ]] || die "expected whole MB, none or default"
          limit=$((10#$3))
          ;;
      esac
      awk -F'\t' -v OFS='\t' -v k="$key" -v limit="$limit" '$1 == k { $4 = limit } { print }' \
        "$ALLOW_LIST" >"$ALLOW_LIST.new"
      mv "$ALLOW_LIST.new" "$ALLOW_LIST"
      ;;
  esac
}

# Unlike build-time setup, an interactive edit must report a failed guest
# update. Keep the previous files until both the kernel and guest agree.
set_guest_names() {
  local name addr pins=()
  for name in $(al_names); do
    for addr in $(addresses_of "$name"); do pins+=("$addr $name"); done
  done
  guest_run "$G_PINS" ${pins[@]+"${pins[@]}"} >/dev/null
}

network_edit() (
  local tmp hash rollback=no
  tmp="$(mktemp -d "$STATE/network.XXXXXXXX")"
  finish_edit() {
    if [[ "$rollback" == yes ]]; then
      warn "update failed, restoring the previous allow-list"
      ALLOW_LIST="$STATE/allow-list"
      RESOLVED="$STATE/.resolved"
      RULES="$STATE/guest.nft"
      if ! cp "$tmp/old/"{allow-list,.resolved,guest.nft} "$STATE/" ||
         ! nft -f "$RULES" || ! set_guest_names; then
        warn "rollback incomplete, check al list and al show"
        return 1
      fi
    fi
    rm -rf "$tmp"
  }
  trap finish_edit EXIT
  mkdir "$tmp/old"
  cp "$ALLOW_LIST" "$RESOLVED" "$RULES" "$tmp/old/"
  cp "$ALLOW_LIST" "$tmp/"
  local ALLOW_LIST="$tmp/allow-list" RESOLVED="$tmp/.resolved" RULES="$tmp/guest.nft"
  edit_entry "$@"
  resolve_names
  expected_pairs >/dev/null
  write_policy closed
  hash="$(policy_hash)"
  [[ "$(date +%s)" -lt "$deadline" ]] || die "rental deadline reached"
  nft -f "$RULES" || die "the kernel rejected the new rules. No changes applied"
  rollback=yes
  boundary_check "$hash"
  set_guest_names || die "could not update guest host names"
  mv "$ALLOW_LIST" "$RESOLVED" "$RULES" "$STATE/"
  rollback=no
  echo "policy-sha256=$hash"
)
