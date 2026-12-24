# What was tested

## Two rentals on December 14, 2026

The first VM never accepted SSH. The client removed the temporary key and
Vast.ai confirmed the instance was gone.

A replacement Vast.ai L40 ran the UI and model after three changes during
first boot. **A fresh launch with all three fixes is still untested.**

- The client now waits for the running VM before saving its SSH host key.
- The firewall uses a set name that Ubuntu 22.04 accepts.
- The gateway has its own Docker bridge with direct routing restricted to
  the guest interface. The published port binds to host loopback only.
  See [Docker port publishing](https://docs.docker.com/engine/network/port-publishing/#direct-routing).

## Checks on the L40

- The guest built the restricted panel and closed the build window before
  receiving the model key.
- The GPU loaded the pinned weights. A fixed completion returned through
  the private gateway and the panel saved the model profile.
- The UI and setup page returned HTTP 200 through the local SSH tunnel.
  PostgreSQL was ready. A test write returned HTTP 403.
- A second `up` reused the instance, deadline and URL. The deletion timer
  was active.

The client didn't sign in or choose a password. Observing the active timer
doesn't establish that the provider will delete an unattended VM. See the
[remaining checks](../PLAN.md#verify-on-a-fresh-rental).

## Network allow-list

On an existing rental, the installed client listed the private model
gateway, displayed the live nftables counters and confirmed that the
guest could connect to `10.242.169.3:4000`. The live policy stayed unchanged.
The offline tests cover edits, DNS refresh, rollback and reconnects with
a changed policy. Those cases still need a disposable Linux host for
verification against the kernel.

The [connection log](commands.md#see-what-the-guest-connected-to) is covered
offline with a simulated journal, and saving it to the Mac with local files. **It is still untested on a rental**,
including whether the provider's kernel accepts the logging rules.

## Disk wipe

The [wipe](commands.md#what-gets-wiped) on `destroy` and before the deadline is
covered offline on scratch directories with simulated system tools and timers. **It is still untested on a
rental**, including how long it takes there.

## Run the local checks

Run these from the repository root. They don't create a rental.

| Command | Coverage |
| --- | --- |
| `make test` | Offline Rust tests and [allow-list tests](../tests/network.sh) using Bash and jq with simulated DNS, guest and firewall responses, [wipe tests](../tests/wipe.sh) and [timer tests](../tests/deadline.sh) |
| `make lint` | Rust formatting, Clippy and ShellCheck |
| `bash tests/preview.sh` | The restricted HTTP handler, using Go without starting a server |
| `make test-recovery` | Encryption, byte-for-byte recovery, PostgreSQL restore, company view and invalid archives |

The [recovery test](../tests/recovery.sh) needs the [backup tools](installing.md#for-backups)
and a cached `postgres:16` Docker image. It uses synthetic data, a disposable
password and a container with networking disabled. It doesn't read Keychain.

## Pinned code

The [sandbox helpers](../host/sandbox.sh) come from
[artex-sbx 0.2.3 at 281d405](https://github.com/atmos/artex-sbx/tree/281d4056a99d8b06285ca2b4d7bcdd7d31663bd8)
under the same [MIT license](../LICENSE) and author. The guest builds ARTEX v0.7.2
at `1418228fc374` with the [restricted HTTP handler](../host/panel-build).

The L40 rental above ran ARTEX v0.7.1. The move to v0.7.2 was checked
against the ARTEX source only: the patched handler line, Dockerfile stages,
listen flags, settings and allowed routes are unchanged, and v0.7.2 adds a
logout route that the preview now allows. **A v0.7.2 rental is still untested.**
Backup verification accepts archives from either release.
