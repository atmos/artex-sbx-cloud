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
- `--until` takes an earlier cutoff in Unix seconds. The default is the
  shorter of the configured deadline and two hours. At least five minutes
  must remain when you approve the order.
- `--avoid-gpu` excludes offers whose GPU name contains the supplied text.

These options apply to a new order. Reconnecting preserves the original
deadline. The dry run shows configured limits without looking up an offer.

## Sign in and reconnect

Open the `http://127.0.0.1:…/` link printed by `up`. For first login the
terminal shows a separate setup token. Use a unique temporary password.
Check the model under **System → LLM**.

```sh
artex-sbx-cloud status
artex-sbx-cloud token
```

`status` checks the saved rental with Vast.ai and shows the setup stage or
active link when available. `token` shows the first-login token in a terminal
until you set a password. Run `up` again to resume setup or reopen the link.

## If setup stops

The VM can start billing before SSH works. Keep `up` running until you see
`Automatic deletion timer verified.` If interrupted, check `status`, then
resume with `up` or end the rental with `destroy`.

If the order is unconfirmed, match the saved `artex-ui-…` label in Vast.ai
before trying again. The client stores the order in
`~/.local/state/artex-sbx-cloud/active.json`. Keep that file until you've
confirmed what happened to the order.

## End the rental

```sh
artex-sbx-cloud destroy
artex-sbx-cloud status
```

`destroy` asks before discarding the rental and its data. `destroy --yes`
skips that prompt. Closing the tunnel leaves the rental running. The
deadline timer depends on the host running and reaching Vast.ai. If deletion
is unconfirmed, check the provider directly for continued billing.

## Work with a backup

Use [backup, backups, verify and restore](backups.md) for local copies.
[`up --company-names-from ID`](company-view.md) can display just the company
names in the preview with your confirmation.
