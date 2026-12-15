# Previewing company names

Plain `up` sends no profile data. To see how many company names a
[backup](backups.md) contains, use a local dry run.

```sh
artex-sbx-cloud up --dry-run --company-names-from latest
```

## Share the names

**The rental operator can read and retain every company display name.**
Proceed only if you can share everything in that field. Replace `latest`
with a backup ID to select a specific snapshot.

```sh
artex-sbx-cloud up --company-names-from latest
```

The client asks for confirmation in a terminal, even on an existing rental.
You can't combine this option with `--yes`. It accepts up to 10,000 ordinary
UTF-8 names from the pinned schema. It sends no other fields, scope, assets,
archive files, model credentials, logins or keys from your backup.

## Reopen the view

Use plain `up` to reconnect. A matching view can be reopened. A different
populated view is never replaced. The guest keeps its own model, login
and network restrictions. Task execution stays disabled.

Destroying the rental discards its copy. Nothing synchronizes back to your
working database. Run `backup` again on your trusted source for a new
recovery point.
