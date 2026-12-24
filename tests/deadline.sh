#!/usr/bin/env bash
# Check the wipe and deletion timers with a fake systemd.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
mkdir bin units
cp "$here/host/deadline" deadline
export CALLS="$tmp/calls" ARTEX_CLOUD_DEADLINE_CONF="$tmp/conf" \
  ARTEX_CLOUD_SYSTEMD_DIR="$tmp/units" ARTEX_CLOUD_PROVIDER_ENV="$tmp/env"
printf '#!/bin/sh\nexec "$@"\n' >bin/sudo
printf '#!/bin/sh\nexit 0\n' >bin/logger
cat >bin/systemctl <<'SH'
#!/bin/sh
echo "$*" >>"$CALLS"
[ "$1" != is-active ] || [ "$2" = --quiet ] || echo active
SH
# macOS date has no -d. The times are only for display there.
cat >bin/date <<'SH'
#!/bin/sh
[ "$1" != -u ] || { echo then; exit; }
exec /bin/date "$@"
SH
chmod +x bin/*
export PATH="$tmp/bin:$PATH"

fail() { echo "FAIL: $*" >&2; exit 1; }
at() { sed -n 's/^OnCalendar=@//p' "units/$1.timer"; }
runs() { sed -n 's/^Unit=//p' "units/$1.timer"; }
now="$(date +%s)"

end=$((now + 7200))
bash deadline arm "$end" vast >/dev/null
[[ "$(at artex-cloud-deadline)" == "$end" && "$(runs artex-cloud-deadline)" == artex-cloud-deadline.service ]] || fail "deletion timer changed"
[[ "$(at artex-cloud-wipe)" == $((end - 600)) && "$(runs artex-cloud-wipe)" == artex-cloud-wipe.service ]] || fail "wrong wipe timer"
grep -q 'deadline" wipe$' units/artex-cloud-wipe.service || fail "wrong wipe command"
grep -q 'deadline" fire$' units/artex-cloud-deadline.service || fail "wrong deletion command"
[[ "$(bash deadline status)" == "deadline=$end provider=vast timer=active wipe_timer=active" ]] || fail "unexpected status"
# Resuming an order whose wipe timer was never installed adds it.
rm units/artex-cloud-wipe.timer
bash deadline arm "$end" vast >/dev/null
[[ "$(at artex-cloud-wipe)" == $((end - 600)) ]] || fail "wipe timer not restored"

bash deadline shorten $((now + 3600)) >/dev/null
[[ "$(at artex-cloud-wipe)" == $((now + 3000)) && "$(at artex-cloud-deadline)" == "$end" ]] || fail "wipe did not move with the deadline"

# A short rental keeps most of its time, and the wipe still comes first.
rm -rf units/* conf
bash deadline arm $((now + 400)) vast >/dev/null
lead=$((now + 400 - $(at artex-cloud-wipe)))
(( lead >= 90 && lead <= 100 )) || fail "wrong lead on a short rental: $lead"

# Only a finished wipe deletes early.
echo 'CONTAINER_ID="C.42"' >"$ARTEX_CLOUD_PROVIDER_ENV"
started() { grep -q '^start --no-block artex-cloud-deadline.service$' calls; }
: >calls
if bash deadline wipe 2>/dev/null || started; then fail "deleted without a wipe script"; fi
echo 'wipe_host() { echo "could not wipe"; exit 1; }' >wipe.sh
if err="$(bash deadline wipe 2>&1)" || started; then fail "deleted after a failed wipe"; fi
[[ "$err" == *"could not wipe. The deadline still applies" ]] || fail "unexpected message: $err"
echo 'wipe_host() { [[ "$1" == 42 ]] && echo wiped; }' >wipe.sh
bash deadline wipe
started || fail "finished wipe did not delete the instance"
echo "Deadline checks passed."
