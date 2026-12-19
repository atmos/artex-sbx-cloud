# Cloud preview plan

The first milestone is a disposable ARTEX console and a private model on
one Vast.ai GPU VM. A user should be able to open it with `artex-sbx-cloud up`,
reconnect from the same Mac and end the rental with `destroy`.

See [how it works](docs/how-it-works.md) for the current implementation and
[what was tested](docs/what-was-tested.md) for the first L40 run. The checks
below describe the remaining work to verify the design.

## Exercise the rental lifecycle offline

Use a fake provider and SSH host to cover the full sequence.

- Run two concurrent `up` calls. Confirm only one order is placed, including
  when the first call loses its connection after the provider accepts it.
- Interrupt setup before SSH, after the deadline is armed and after the
  host starts building. Resume the same order without extending the deadline.
- Simulate an ambiguous order, a mismatched owner label and an unconfirmed
  deletion. Keep enough state for the operator to identify a billable VM.
- Occupy port 8787 with another healthy UI. Verify that the printed link
  reaches the right instance after the client exits. Drop the tunnel and
  check that reconnecting leaves ARTEX running.

## Check the private gateway

On a disposable Linux host, use a dummy service to test the guest's network
policy before and after restarting the gateway and guest. Check that the
guest can reach the gateway and cannot connect directly to the engine or
other host services. Confirm the gateway has no public listener.

Verify that the build window is closed before the model key reaches the
guest. Check that missing or unexpected network state prevents a reconnect
and that no setup token appears in logs.

## Verify on a fresh rental

- Launch with the packaged fixes and no manual edits. Record startup time,
  peak disk use, quoted price and actual cost.
- Confirm model readiness, a fixed completion, the restricted UI and a
  reconnect. Check the timer before disconnecting the Mac.
- Test explicit destruction and unattended expiry on separate rentals.
  Confirm removal and temporary key cleanup with the provider in each case.
- Run one rental longer than two hours, ideally close to the 48-hour limit.
  Watch the model server, disk use and tunnel reconnects over that time,
  and confirm the deletion timer still fires at the configured deadline.

## Before the first full release

`v0.1.1-preview` is tagged. To drop the preview label:

- Finish [verify on a fresh rental](#verify-on-a-fresh-rental), including
  the long rental, and record the results in
  [what was tested](docs/what-was-tested.md).
- Decide whether to move the pinned ARTEX build from v0.7.1 to v0.7.2,
  which atmos.org lists for artex-sbx, and update the artex-sbx pin to match.
- Add a page or line for artex-sbx-cloud on atmos.org.
- Bump the version in `Cargo.toml`, tag it, and create a GitHub release.
  Optionally attach a prebuilt Mac binary so users don't need Rust.

## Possible changes to artex-sbx

These are proposals for the native script. The cloud client currently
bundles the [helpers](host/sandbox.sh) it uses.

- `status --json` could report the revision, guest and service health,
  tunnel ports and live network policy without credentials.
- `check` could compare the active policy with the expected destinations
  and fail if the evidence is missing or the build window is open.
- `up --no-build --no-token` could refuse to rebuild after credentials
  arrive and keep setup tokens out of unattended logs.

Keep the preview limited to the console. Running tasks, copying projects
and distributing prebuilt guest disks remain outside this milestone.
Keep [personal backups](docs/backups.md) separate from guest images.
