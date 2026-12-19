# Settings and credentials

## Start with a template

```sh
artex-sbx-cloud init
```

This writes a private copy of [config.example.toml](../config.example.toml)
to `~/.config/artex-sbx-cloud/config.toml`. Set `ARTEX_SBX_CLOUD_CONFIG` to
use a different file for both setup and subsequent commands. Fill in all
empty strings and replace the zero sizes before running `doctor`.

## Import an existing file

If you have a TOML file with the required fields, use this **instead of**
creating a template.

```sh
artex-sbx-cloud init --from ./settings.toml
```

The import keeps the model, provider, R2 bucket, timeouts, model server
settings and three artifact records. It drops comments and unrelated fields,
including nested ones. Review the result, especially the price limit. Normal
use rejects unknown fields to catch misspellings.

Neither form of `init` overwrites a file or copies credentials. Repeating it
with the same private output reports `Already current`. If you already have
a working cloud config, keep it and check the credential sources below.

## Model and R2 objects

Set `model` to the name ARTEX will use. In `[r2]`, set `account_id` to the
32 lowercase hex digits of your Cloudflare account ID and `bucket` to the
bucket name.

| Table | File in the bucket |
| --- | --- |
| `[artifacts.model]` | GGUF model weights |
| `[artifacts.engine_image]` | Zstandard-compressed Docker archive of the llama.cpp server |
| `[artifacts.litellm_image]` | Zstandard-compressed Docker archive of the LiteLLM gateway |

Give each object a file `name`, a bucket-relative `key`, its `size` in bytes
and its `sha256` as 64 lowercase hex digits. Use the bytes as uploaded,
including compression. `doctor --online` checks sizes. The host checks each
digest after download.

The optional `[model_server]` settings default to `context = 262144`,
`parallel = 1`, `kv = "q8_0"` and `drafting = "mtp"`. Use `drafting = "off"`
for a model without multi-token prediction.

## Price and time limits

The default `[provider]` searches Vast.ai for one GPU with at least 45 GB
of GPU memory and 64 GB of system memory. It requests 120 GB of disk.
`max_dph` defaults to $2 per hour. Use `avoid_gpus` to exclude GPU names by
case-insensitive substring.

### Timeouts

In `[timeouts]`, the template sets `instance_deadline = "2h"` and
`signed_url = "1h"`. You can raise `instance_deadline` to at most `48h`;
longer values are rejected. The quote before each order covers the whole
deadline, so 48 hours at the default $2 per hour can cost up to $96 in
compute. Signed links must expire within the configured duration and seven
days. Durations accept units such as `90m` or `1h30m`.

## Credentials

Keep secrets out of TOML. Add generic passwords to macOS Keychain under
the service **`artex-sbx-cloud`**, or set the corresponding environment
variables. A nonempty override takes precedence for that account.

| Keychain account | Environment override |
| --- | --- |
| `vast-api-key` | `ARTEX_SBX_CLOUD_PROVIDER_API_KEY` |
| `r2-access-key-id` | `ARTEX_SBX_CLOUD_R2_ACCESS_KEY_ID` |
| `r2-secret-access-key` | `ARTEX_SBX_CLOUD_R2_SECRET_ACCESS_KEY` |

The client only looks under this service. If your keys are saved elsewhere,
add them here or use the overrides. The separate `backups-v1` password
protects [encrypted backups](backups.md#keep-a-recovery-copy).

## Check the setup

```sh
artex-sbx-cloud doctor
artex-sbx-cloud doctor --online
artex-sbx-cloud up --dry-run
```

`doctor` checks configuration and credential sources without retrieving
Keychain passwords. `--online` uses the credentials to search Vast.ai offers
and check R2 metadata. The dry run prints the configured limits offline.
None of these commands creates a rental.
