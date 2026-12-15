# Installing

## On your Mac

Build from the repository root with Rust 1.100.0 and Make. The client uses
the system OpenSSH, curl and Keychain. The build includes the host scripts.

```sh
make install
artex-sbx-cloud --version
```

The default install directory is `~/.local/bin`. Add it to your shell's
`PATH` if needed. To install into `~/tools/bin`, run
`make install PREFIX="$HOME/tools"`.

## For a rental

You'll need Vast.ai credit, a provider API key and read access to a Cloudflare
R2 bucket containing the model and two container images. The client uses
existing objects. It doesn't build or upload them.

Run `artex-sbx-cloud init` to start with a template, or import settings from
an [existing file](settings.md#import-an-existing-file). Then follow
[Settings and credentials](settings.md) to check the setup before spending
anything.

## For backups

Install GnuPG and the PostgreSQL client tools.

```sh
brew install gnupg libpq
```

To pull a fresh archive over SSH, you also need
[artex-sbx](https://github.com/atmos/artex-sbx) on the source host.
If you already have an archive, you can [verify and save it](backups.md)
locally. Both paths work without `init`.
