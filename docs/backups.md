# Backups and recovery

Keep your working database on a trusted `artex-sbx` host. The cloud client
can [use GnuPG and PostgreSQL tools](installing.md#for-backups) to keep
encrypted copies on your Mac. Starting or ending a rental leaves these
copies alone.

## Back up a host over SSH

Replace `linux-box` with your SSH host or alias.

```sh
artex-sbx-cloud backup --host linux-box
```

The client reuses the native SSH tunnel when available. It looks for
`artex-sbx` on the host's `PATH`, in `~/.local/bin` or in the cache populated
by `artex-sbx --host`. The remote shell removes its temporary archive on
normal exit.

The default hot backup leaves services running. Files may change during the
database dump. For a consistent recovery point, finish ongoing work first.
`--cold` stops ARTEX services while taking the backup and restarts them
afterward. Use a current native script. Older 0.2.0 builds dumped the
database before stopping services.

```sh
artex-sbx-cloud backup --host linux-box --cold
```

## Save an existing archive

Only use archives you trust. The original file remains unencrypted.

```sh
artex-sbx-cloud verify --file ~/backups/artex.tgz
artex-sbx-cloud backup ~/backups/artex.tgz
```

The full archive preserves the database, companies, scope, assets, settings,
data, keys, skills, network policy and environment files as supplied.

## Keep a recovery copy

Snapshots live in `~/.local/state/artex-sbx-cloud/backups/`. The client
decrypts each new encrypted copy and compares its SHA-256 with the original
before saving the private `.tgz.gpg` file.

**Save the Keychain password separately in a password manager.** Look under
service `artex-sbx-cloud`, account `backups-v1`. Keep an independent copy of
the encrypted files as well. With that password, standard GnuPG can recover
an archive if you lose your Mac.

## Find and verify a snapshot

```sh
artex-sbx-cloud backups
artex-sbx-cloud verify latest
```

IDs contain the source UTC timestamp and a digest prefix. `latest` uses the
time of the backup, regardless of import order. If two snapshots share the
latest timestamp, use an explicit ID from `backups`.

Verification checks the nested format-1 archives, the ARTEX release
(v0.7.1 or v0.7.2) and its pinned revision, data directory, key format,
gzip integrity and readability of the PostgreSQL dump. It rejects links,
special files and archives over 128 GiB. It never executes dump SQL. Only
a restore rehearsal on a trusted system can establish that the key matches
the database and ARTEX starts.

## Recover the archive

```sh
artex-sbx-cloud restore latest --output ~/artex-recovered.tgz
```

This creates a new private, **unencrypted** file on the Mac. It refuses to
overwrite an existing file. The original login data and keys travel with
the archive.

To load that file on a trusted recovery machine, use the native
[artex-sbx restore command](https://github.com/atmos/artex-sbx/blob/main/docs/commands.md#backup-and-restore).
It replaces the destination database and files. Keep a separate copy first.
Use `--no-allow-list` to retain the destination network policy. Native restore
leaves the destination environment in place.
