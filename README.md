# artex-sbx-cloud

A Mac command-line client for trying the [ARTEX](https://github.com/BaaRai/ARTEX)
web UI with a private model on a rented GPU. It can also keep encrypted backups
of your own [artex-sbx](https://github.com/atmos/artex-sbx) host on your Mac.

## Where this stands

**This is a preview.** You can sign in and check the model under
**System → LLM**. Task execution is disabled. A rental lasts two hours
by default, and you can [set it as long as 48 hours](docs/settings.md#timeouts).

The UI and model worked on a Vast.ai L40 on December 14, 2026, after three
fixes during setup. A fresh launch with all three fixes is still untested.
[What was tested](docs/what-was-tested.md) covers that run and the local tests.

## Getting started

[Install the client](docs/installing.md) on your Mac. For a rental you need
a Vast.ai account and three files in Cloudflare R2. You can
[import an existing TOML file](docs/settings.md#import-an-existing-file)
or create a template at `~/.config/artex-sbx-cloud/config.toml` with
`init`.

```sh
artex-sbx-cloud init
```

Fill in the [settings and credentials](docs/settings.md), then check them
locally and review the compute limit.

```sh
artex-sbx-cloud doctor
artex-sbx-cloud up --dry-run
```

### Open the UI

```sh
artex-sbx-cloud up
```

Review the quote before accepting. Transfer costs extra. Keep the client
running until it verifies the deletion timer. Open the local URL it prints
and use the separate setup token for your first login. Run `up` again to
reconnect to the same rental.

### View the guest's network access

Once the preview is ready, check its saved destinations and the live firewall.

```sh
artex-sbx-cloud al list
artex-sbx-cloud al show
artex-sbx-cloud logs --connections
```

Each rental starts with only the private model gateway. You can
[manage the allow-list](docs/commands.md#manage-the-guest-allow-list)
for that rental without restarting the guest.

### End the rental

**Billing continues after you close the browser or SSH tunnel.** End the
rental and confirm removal when you're done. This
[overwrites the rental's data](docs/commands.md#what-gets-wiped) before deleting it.

```sh
artex-sbx-cloud destroy
artex-sbx-cloud status
```

## Back up your own host

You can [save and recover a backup](docs/backups.md) without a rental or
cloud credentials. Replace `linux-box` with your SSH host.

```sh
artex-sbx-cloud backup --host linux-box
artex-sbx-cloud verify latest
```

## More

- [Installing](docs/installing.md)
- [Settings and credentials](docs/settings.md)
- [Commands and rental costs](docs/commands.md)
- [How it works](docs/how-it-works.md)
- [Backups and recovery](docs/backups.md)
- [Previewing company names](docs/company-view.md)
- [What was tested](docs/what-was-tested.md)
- [Development plan](PLAN.md)
