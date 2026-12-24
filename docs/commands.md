# Commands and rental costs

Run `artex-sbx-cloud <command> --help` for the flags on any command.

## Before you rent

| Command | What it does |
| --- | --- |
| `init` | Creates a private [settings template](settings.md) |
| `init --from FILE` | Copies supported settings from a TOML file |
| `doctor` | Checks settings and locates credentials offline |
| `doctor --online` | Searches offers and checks the three object sizes without renting |
| `up --dry-run` | Shows the model, memory requirement and configured compute limit offline |

## Set a budget

```sh
artex-sbx-cloud up --max-spend 3
```

For a new rental, `up` checks the account balance and selects the cheapest
matching offer it finds. It shows the rate, remaining time and maximum
quoted compute cost before asking for confirmation. **Transfer costs extra.**

- `--max-spend 3` rejects a compute quote above $3. It won't shorten the
  rental to meet that budget. `--yes` skips the question and requires a cap.
- `--until` takes an earlier cutoff in Unix seconds. Without it the rental
  runs for the configured deadline, two hours by default and at most 48.
  At least five minutes must remain when you approve the order.
- `--avoid-gpu` excludes offers whose GPU name contains the supplied text.

These options apply to a new order. Reconnecting preserves the original
deadline. The dry run shows configured limits without looking up an offer.

## Sign in and reconnect

Open the `http://127.0.0.1:…/` link printed by `up`. On first login the
setup page asks for the setup token shown in the terminal, then a password
of at least 12 characters. Use a unique temporary password.
Check the model under **System → LLM**.

```sh
artex-sbx-cloud status
artex-sbx-cloud token
```

`status` checks the saved rental with Vast.ai and shows the setup stage or
active link when available. Until you set a password, `up`, `status` and
`token` show the setup token. They only print it in a terminal, so it stays out
of pipes and logs. Run `up` again to resume setup or reopen the link.

## Manage the guest allow-list

Run these commands on your Mac once the preview is ready. Use
`network-allow-list`, `allow-list` or `al`. With no subcommand, you get the
saved list. These commands only operate on the current rental.

| Command | What it does |
| --- | --- |
| `artex-sbx-cloud al list` | Shows endpoints, upload budgets and notes. Also accepts `ls` |
| `artex-sbx-cloud al show` | Prints the live nftables rules and counters |
| `artex-sbx-cloud al add https://example.com docs` | Allows TCP port 443 with the optional note `docs` |
| `artex-sbx-cloud al budget example.com:443 50` | Sets the upload budget to 50 MB per hour for that destination |
| `artex-sbx-cloud al test https://example.com` | Checks one or more TCP destinations from the guest |
| `artex-sbx-cloud al apply` | Resolves names again, reloads the firewall and updates guest host names |
| `artex-sbx-cloud al rm example.com:443` | Removes the entry. Also accepts `remove`, `del` and `delete` |

**Adding an entry gives the whole guest access to each resolved IPv4 address
on that TCP port.** A URL path does not limit that access. HTTP defaults to
80 and HTTPS to 443. You can also give an explicit `host:port`. Additional
destinations must use public IPv4 addresses. The private model gateway
at `10.242.169.3:4000` stays on the list. Keep secrets out of notes.

Each change refreshes DNS and takes effect immediately. A name without
an IPv4 answer opens nothing. Run `al apply` to retry. Adding an existing
host and port keeps its note. To change a note or destination, remove the
entry and add it again, then restore any custom budget.

Use `budget example.com:443 default` to restore 200 MB per hour or
`budget example.com:443 none` to remove the hourly limit. The shared
1,000 kbit/s upload limit still applies. Reloading resets firewall counters
and budget state.

With no endpoints, `al test` checks the list and tries a destination
expected to be blocked. A mismatch returns a nonzero exit code. A blocked
result can also mean the service refused the connection or timed out.

Changes persist across reconnects and expire with the rental. They leave
task execution disabled. If a policy check fails, compare `al list` with
`al show` and check `artex-sbx-cloud status`. A new rental starts with the
gateway alone.

## See what the guest connected to

```sh
artex-sbx-cloud logs --connections
artex-sbx-cloud logs --connections -n 200
```

```
2026-12-23T10:00:00+0000  allowed  TCP  10.242.169.3:4000
2026-12-23T10:00:04+0000  blocked  TCP  9.9.9.9:443
```

Each line is a new connection the firewall let through or a packet it
blocked, oldest first. You get the latest 40 unless you pass `-n`, up to
10,000. The preview must be ready. Entries go back to when the guest first
started, so they include downloads made while the panel was built.

- `allowed` means the firewall let it through, not that the other end
  answered. A blocked program that keeps trying makes several lines.
- Lines have addresses and ports, not names or contents.
- The guest syncs its clock over UDP 123 during the build. Time sync is turned
  off when the build window closes.
- Logging is limited to 50 allowed connections and 10 blocked packets a
  second after an initial burst. Traffic over a sending limit isn't logged.
  `al show` has the counters.
- The host keeps the log outside the guest. It survives allow-list changes.

### The copy on your Mac

The rental's log is lost with the rental, so the client keeps a copy in
`~/.local/state/artex-sbx-cloud/logs/<rental label>/connections.log`,
readable only by you. `up`, `status` and `logs --connections` update it once
the preview is ready, and `destroy` updates it before deleting the rental.
These commands wait at most 30 seconds for the log. If the copy fails,
`destroy` says so and deletes the rental anyway.

**Nothing runs in between.** If a rental ends at its deadline, you have what
the last of those commands saved. Run `status` near the end to get the rest,
but before the [wipe](#what-gets-wiped) starts 10 minutes ahead of the deadline.
Copies aren't deleted for you. Only connections are saved, not the setup,
model or ARTEX logs.

A rental started with an older client doesn't log connections, and the
command says so. Start a new rental to get the log.

## If setup stops

The VM can start billing before SSH works. Keep `up` running until you see
`Automatic deletion timer verified.` If interrupted, check `status`, then
resume with `up` or end the rental with `destroy`.

If the order is unconfirmed, match the saved `artex-ui-…` label in Vast.ai
before trying again. The client stores the order in
`~/.local/state/artex-sbx-cloud/active.json`. Keep that file until you've
confirmed what happened to the order.

### If the VM never boots

Some machines accept an order but never start the VM. `up` deletes the
instance when Vast.ai reports it as `exited`, or after four minutes without
SSH. It then skips that machine for 24 hours, so running `up` again
gets a different one. The quote shows the machine number.

The list is in `~/.local/state/artex-sbx-cloud/failed-machines.json`. Delete
the file to allow those machines again. To skip a whole GPU type, use
`--avoid-gpu`.

## End the rental

```sh
artex-sbx-cloud destroy
artex-sbx-cloud status
```

`destroy` asks before wiping and deleting the rental. `destroy --yes`
skips that prompt. Closing the tunnel leaves the rental running. The
deadline timer depends on the host running and reaching Vast.ai. If deletion
is unconfirmed, check the provider directly for continued billing.

### What gets wiped

Before deleting the instance, `destroy` stops the guest and model, then
overwrites the guest's disk, keys and setup files with zeros. It deletes the
model, Docker data and system logs, and fills the free space with zeros to
cover them. **This takes up to 10 minutes, and the rental bills until it's
deleted.**

- If the wipe fails or runs out of time, `destroy` says so and deletes the
  rental anyway.
- The operating system and deletion timer stay in place until Vast.ai removes
  the instance. If that request fails, the timer still ends the rental.
- An instance that isn't running when you destroy it is deleted without a wipe.
- A rental left to expire wipes itself first, starting 10 minutes before the
  deadline, or later on rentals under 40 minutes. **The preview stops
  working at that point.** Once wiped, the rental is deleted without waiting for
  the deadline. If the wipe fails or is still running, the rental is deleted
  at the deadline as usual.
- Rentals started with an older client expire without a wipe. Use `destroy`.
- The provider controls the physical disk. A wipe can't reach snapshots or
  copies the operator made, or blocks its storage has already moved.

## Work with a backup

Use [backup, backups, verify and restore](backups.md) for local copies.
[`up --company-names-from ID`](company-view.md) can display just the company
names in the preview with your confirmation.
