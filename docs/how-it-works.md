# How it works

## On the Mac

The Rust client tracks one rental in `~/.local/state/artex-sbx-cloud/`.
It locks the state while placing an order and saves a unique label before
requesting a VM. A reconnect checks the provider's instance ID and label
before reusing the rental.

The client creates a separate SSH key for each rental. Once Vast.ai reports
the VM running, the client connects, checks the instance ID and KVM device,
and verifies the connection again with the saved host key.

## On the GPU host

The client first installs a systemd timer for the absolute deadline. The
host uses its instance credential to request deletion. It can do this while
the Mac is offline. If deletion fails, powering off can still leave storage
charges. [Confirm removal](commands.md#end-the-rental) with the provider.

The client sends the bundled host scripts and signed R2 download links.
The host checks the SHA-256 of each download, loads the model in llama.cpp
and runs LiteLLM as the gateway. The provider API key and R2 secret stay on
the Mac. The rental operator can access files and data on that machine,
including model weights.

On `destroy`, the client sends a [wipe script](../host/wipe.sh) over the same
pinned connection before asking Vast.ai to delete the instance. It checks the
instance ID and leaves the deletion timer alone. If nobody runs `destroy`, a
second systemd timer runs the same script shortly before the deadline. The
deletion timer doesn't depend on it. See
[what gets wiped](commands.md#what-gets-wiped).

## Inside the guest

The host starts an unprivileged QEMU/KVM guest using helpers from
[artex-sbx](https://github.com/atmos/artex-sbx). A temporary network window
lets it build the ARTEX panel. After the window closes, the host checks
that the guest's allow-list contains only the private gateway before
giving the guest a model key.

The gateway has its own Docker bridge. The model server is on a separate
network. The guest checks a fixed completion through the gateway, then
starts the panel and PostgreSQL with the model profile saved.

## After the preview is ready

The [network commands](commands.md#manage-the-guest-allow-list) use the
rental's pinned SSH connection. The host checks the rental label, deadline,
guest state and closed build window before changing the policy. It validates
literal addresses and DNS answers, loads the new rules and updates the
guest's host names. If the guest update fails, the host tries to restore
the previous policy.

After each successful change the Mac saves a fingerprint of the list,
DNS answers and generated rules in `active.json`. A reconnect checks that
fingerprint and compares the live set of IP addresses and ports with the
saved destinations. Without a fingerprint it expects the original
gateway-only policy. An interrupted update can leave the two machines
out of sync. In that case reconnects and further edits fail, while
`al list`, `al show` and `destroy` remain available.

## Back in the browser

The client forwards only the web UI over SSH. It tries odd loopback ports
from 8787 through 8801 and checks both the page and readiness response
against this rental's label. The SSH tunnel stays up when the command exits.

The panel permits login and model checks. There is no runner, worker,
project upload, public web port or recording proxy forward. Plain `up` sends
no profile data. [Encrypted backups](backups.md) stay on the Mac. Sharing
[company display names](company-view.md) takes a separate confirmation.
