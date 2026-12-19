#!/usr/bin/env bash
# No real data, credentials, published ports, host mounts or persistent database.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
export COPYFILE_DISABLE=1
tmp="$(mktemp -d)"
db=""
cleanup() {
  if [[ -n "$db" ]]; then docker stop --time 3 "$db" >/dev/null; fi
  rm -rf "$tmp"
}
trap cleanup EXIT
db="$(docker run -d --rm --pull never --network none \
  --tmpfs /var/lib/postgresql/data -e POSTGRES_HOST_AUTH_METHOD=trust postgres:16)"
sql() { docker exec -i "$db" psql -X -qAt -U postgres -v ON_ERROR_STOP=1 -d "$1"; }
for _ in {1..40}; do
  if docker exec "$db" pg_isready -q -h 127.0.0.1 -U postgres; then break; fi
  sleep 1
done
sql postgres <<'SQL'
CREATE DATABASE original;
CREATE DATABASE recovered;
CREATE DATABASE preview;
SQL
sql original <<'SQL'
CREATE TABLE companies (id bigserial primary key, name text not null, nkey text not null, logo text, created_at timestamptz default now(), updated_at timestamptz default now());
INSERT INTO companies(name, nkey, logo) VALUES
  ('Example & Sons', 'ex', 'ONLY-IN-ORIGINAL'),
  ('L''Atelier – 東京', 'latelier', NULL);
CREATE TABLE private_data(secret text);
INSERT INTO private_data VALUES ('PRIVATE-TEST-VALUE');
SQL
mkdir -p "$tmp/inner" "$tmp/outer" "$tmp/files"/{data,keys,skills}
printf '%064d\n' 1 > "$tmp/files/keys/secret.key"
printf 'synthetic evidence\n' > "$tmp/files/data/test.txt"
printf 'NOT-TO-BE-PRINTED\n' > "$tmp/outer/artex.env"
: > "$tmp/outer/allow-list"
docker exec "$db" pg_dump -U postgres -Fc --no-owner --no-privileges original > "$tmp/inner/db.dump"
cat >"$tmp/outer/MANIFEST" <<'MANIFEST'
format=1
artex-sbx=0.2.1
made_by=artex-sbx
artex_ref=v0.7.2
artex_commit=1418228fc374b9df6bcb2fa1dded695571bf7ceb
created=20261214T230000Z
mode=cold
MANIFEST
cat >"$tmp/inner/MANIFEST" <<'MANIFEST'
format=1
created=2026-12-14T23:00:00Z
mode=cold
arch=x86_64
postgres=16
artex_ref=v0.7.2
MANIFEST
pack() {
  tar -C "$tmp/files" -cf "$tmp/inner/files.tar" data keys skills
  tar -C "$tmp/inner" -cf "$tmp/outer/artex.tar" MANIFEST db.dump files.tar
  tar -C "$tmp/outer" -czf "$tmp/input.tgz" MANIFEST artex.tar allow-list artex.env
}
pack
bin=target/debug/artex-sbx-cloud
"$bin" verify --file "$tmp/input.tgz"
ARTEX_TEST_DIR="$tmp" cargo test --locked --offline backups::tests::native_roundtrip -- --ignored
cmp "$tmp/input.tgz" "$tmp/out.tgz"
sql preview <<'SQL'
CREATE TABLE companies (id bigserial primary key, name text not null, nkey text not null unique, logo text, created_at timestamptz default now(), updated_at timestamptz default now());
SQL
[[ "$(sql preview < "$tmp/projection.sql")" == 2 ]]
[[ "$(sql preview < "$tmp/projection.sql")" == 2 ]]
[[ "$(sql preview <<<'SELECT name FROM companies ORDER BY id;')" == "$(sql original <<<'SELECT name FROM companies ORDER BY id;')" ]]
[[ "$(sql preview <<<'SELECT count(logo) FROM companies;')" == 0 ]]
[[ "$(sql preview <<<"SELECT count(*) FROM companies WHERE nkey LIKE 'preview-%';")" == 2 ]]
sql preview <<<"INSERT INTO companies(name,nkey) VALUES ('Existing','existing');"
if sql preview < "$tmp/projection.sql" >/dev/null 2>&1; then echo "Overwrote a populated view" >&2; exit 1; fi
[[ "$(sql preview <<<'SELECT count(*) FROM companies;')" == 3 ]]
tar -xOzf "$tmp/out.tgz" artex.tar | tar -xOf - db.dump |
  docker exec -i "$db" pg_restore -U postgres --no-owner --no-privileges --exit-on-error -d recovered
[[ "$(sql recovered <<<'SELECT count(*) FROM companies;')" == 2 ]]
[[ "$(sql recovered <<<'SELECT secret FROM private_data;')" == PRIVATE-TEST-VALUE ]]
tar -xOzf "$tmp/out.tgz" artex.tar | tar -xOf - files.tar | tar -xOf - data/test.txt | cmp - "$tmp/files/data/test.txt"
reject() {
  if "$bin" verify --file "$tmp/input.tgz" >"$tmp/result" 2>&1; then
    echo "Accepted bad backup ($1)" >&2; exit 1
  fi
  if grep -qE 'NOT-TO-BE-PRINTED|PRIVATE-TEST-VALUE|Example & Sons' "$tmp/result"; then exit 1; fi
}
head -c "$(($(wc -c < "$tmp/input.tgz") - 5))" "$tmp/out.tgz" > "$tmp/input.tgz"
reject truncated
mv "$tmp/files/keys/secret.key" "$tmp/key"
pack
reject missing-key
mv "$tmp/key" "$tmp/files/keys/secret.key"
ln -s ../../outside "$tmp/files/data/link"
pack
reject unsafe-link
unlink "$tmp/files/data/link"
cp "$tmp/inner/db.dump" "$tmp/good.dump"
head -c 128 "$tmp/good.dump" > "$tmp/inner/db.dump"
pack
reject invalid-dump
cp "$tmp/good.dump" "$tmp/inner/db.dump"
sed 's/format=1/format=2/' "$tmp/outer/MANIFEST" > "$tmp/new"
mv "$tmp/new" "$tmp/outer/MANIFEST"
pack
reject future-format
echo "Encrypted recovery, PostgreSQL 16 restore and names-only view passed."
