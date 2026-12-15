//! Versioned, private copies of intact artex-sbx archives. No rental, R2
//! credentials or running VM is needed to import, verify, list or recover one.
use crate::archive::{self, Info};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

const EXT: &str = ".tgz.gpg";
type Key = Zeroizing<Vec<u8>>;

// Match artex-sbx's per-host ControlPath. The existing authenticated
// connection can remain usable when a new direct connection cannot route.
fn native_tunnel(state: &Path, host: &str) -> PathBuf {
    let name = if host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
    {
        host.to_string()
    } else {
        format!("+{}", &hex::encode(Sha256::digest(host.as_bytes()))[..24])
    };
    state.join("hosts").join(format!("{name}.tunnel"))
}

#[cfg(target_os = "macos")]
fn key(create: bool) -> Result<Key> {
    use crate::credentials::SERVICE;
    use security_framework::os::macos::keychain::SecKeychain;
    const ACCOUNT: &str = "backups-v1";
    const NOT_FOUND: i32 = -25300;
    let chain = SecKeychain::default()?;
    match chain.find_generic_password(SERVICE, ACCOUNT) {
        Ok((secret, _)) => {
            ensure!(
                secret.len() == 64 && secret.iter().all(u8::is_ascii_hexdigit),
                "invalid backup key in Keychain"
            );
            Ok(Zeroizing::new(secret.to_vec()))
        }
        Err(err) if create && err.code() == NOT_FOUND => {
            let mut bytes = Zeroizing::new([0; 32]);
            File::open("/dev/urandom")?.read_exact(&mut *bytes)?;
            let pass = Zeroizing::new(hex::encode(&bytes[..]).into_bytes());
            chain.add_generic_password(SERVICE, ACCOUNT, &pass)?;
            println!(
                "Created the backups-v1 password in Keychain under artex-sbx-cloud. Keep a separate recovery copy."
            );
            Ok(pass)
        }
        Err(err) => Err(err)
            .context("cannot read the artex-sbx-cloud backups-v1 password in the default Keychain"),
    }
}

#[cfg(not(target_os = "macos"))]
fn key(_: bool) -> Result<Key> {
    anyhow::bail!("encrypted backups require macOS Keychain")
}

// GnuPG's regular symmetric format also lets the owner recover on a
// different machine with their saved password. No user configuration,
// password on the command line, gpg-agent or persistent passphrase cache.
fn crypt(input: &mut File, output: &File, key: &[u8], encrypt: bool) -> Result<()> {
    input.rewind()?;
    let gpg = [
        "/opt/homebrew/bin/gpg",
        "/usr/local/bin/gpg",
        "/usr/bin/gpg",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file())
    .context("install GnuPG with brew install gnupg")?;
    let home = tempfile::tempdir()?;
    let mut cmd = Command::new(gpg);
    cmd.env_clear()
        .args(["--no-options", "--homedir"])
        .arg(home.path())
        .args([
            "--batch",
            "--no-autostart",
            "--pinentry-mode",
            "loopback",
            "--passphrase-fd",
            "0",
            "--no-symkey-cache",
            "--output",
            "-",
        ]);
    if encrypt {
        cmd.args([
            "--s2k-count",
            "65011712",
            "--compress-algo",
            "none",
            "--cipher-algo",
            "AES256",
            "--set-filename",
            "artex.tgz",
            "--symmetric",
        ]);
    } else {
        cmd.arg("--decrypt");
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    // GPG reads the first line on fd 0 for the passphrase and the remaining
    // bytes as the message. A pulled archive needs no named plaintext file.
    let written = (|| -> io::Result<u64> {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(key)?;
        stdin.write_all(b"\n")?;
        io::copy(input, &mut stdin)
    })();
    let status = child.wait()?;
    written?;
    ensure!(
        status.success(),
        "GnuPG failed. Check the backup, Keychain password and free space"
    );
    Ok(())
}

fn digest(file: &mut File) -> Result<String> {
    file.rewind()?;
    let mut hash = Sha256::new();
    let len = io::copy(&mut file.take(archive::MAX_BYTES + 1), &mut hash)?;
    ensure!(len <= archive::MAX_BYTES, "backup exceeds 128 GiB");
    file.rewind()?;
    Ok(hex::encode(hash.finalize()))
}

fn valid_id(id: &str) -> bool {
    let Some((date, sha)) = id.split_once('-') else {
        return false;
    };
    date.len() == 16
        && date.bytes().zip(b"00000000T000000Z").all(|(c, &t)| {
            if t == b'0' {
                c.is_ascii_digit()
            } else {
                c == t
            }
        })
        && sha.len() == 64
        && sha.bytes().all(|c| c.is_ascii_hexdigit())
}

pub struct Backups(PathBuf);

impl Backups {
    pub fn open() -> Result<Self> {
        let home = std::env::var_os("HOME").context("HOME missing")?;
        let path = PathBuf::from(home).join(".local/state/artex-sbx-cloud/backups");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)?;
        for dir in [&*path, path.parent().unwrap()] {
            let meta = dir.symlink_metadata()?;
            ensure!(
                meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
                "expected a private backup directory"
            );
        }
        Ok(Self(path))
    }

    fn ids(&self) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            if let Some(id) = entry.file_name().to_str().and_then(|f| f.strip_suffix(EXT))
                && valid_id(id)
            {
                ensure!(
                    entry.file_type()?.is_file(),
                    "expected a regular backup file"
                );
                ids.push(id.to_owned());
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }

    pub fn list(&self) -> Result<()> {
        let ids = self.ids()?;
        println!("Local backups  {}", self.0.display());
        if ids.is_empty() {
            println!("No saved backups.");
        }
        for id in ids.iter().rev() {
            println!("{}  {} bytes", &id[..29], self.path(id).metadata()?.len());
        }
        Ok(())
    }

    fn path(&self, id: &str) -> PathBuf {
        self.0.join(format!("{id}{EXT}"))
    }

    fn select(&self, wanted: &str) -> Result<String> {
        let ids = self.ids()?;
        if wanted == "latest" {
            let latest = ids.last().context("no saved backups")?;
            ensure!(
                ids.len() < 2 || ids[ids.len() - 2][..16] != latest[..16],
                "multiple snapshots at the latest timestamp. Choose a backup ID"
            );
            return Ok(latest.clone());
        }
        ensure!(wanted.len() >= 29, "use a backup ID from backups");
        let mut found = ids.into_iter().filter(|id| id.starts_with(wanted));
        let id = found.next().context("backup not found")?;
        ensure!(
            found.next().is_none(),
            "ambiguous ID. Use the complete ID from the filename"
        );
        Ok(id)
    }

    pub fn pull(&self, host: &str, cold: bool) -> Result<()> {
        ensure!(
            !host.is_empty()
                && !host.starts_with('-')
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-@".contains(&b)),
            "provide a trusted SSH host alias"
        );
        let script = r#"set -eu
umask 077
if command -v artex-sbx >/dev/null; then sbx=artex-sbx
elif test -x "$HOME/.local/bin/artex-sbx"; then sbx="$HOME/.local/bin/artex-sbx"
else sbx="$HOME/.cache/artex-sbx/artex-sbx"; fi
test -x "$sbx" || test "$sbx" = artex-sbx || exit 127
work=$(mktemp -d)
trap 'rm -f "$work/backup.tgz"; rmdir "$work"' EXIT
"$sbx" backup COLD "$work/backup.tgz" >&2
cat "$work/backup.tgz""#;
        let mut incoming = tempfile::tempfile()?;
        let mut ssh = crate::credentials::command("/usr/bin/ssh");
        let state = std::env::var_os("ARTEX_SBX_STATE")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var_os("XDG_STATE_HOME")
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.0.parent().unwrap().parent().unwrap().to_path_buf())
                    .join("artex-sbx")
            });
        let tunnel = native_tunnel(&state, host);
        if tunnel
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_socket())
        {
            ssh.arg("-S").arg(tunnel);
        }
        let mut child = ssh
            .args([
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "ForwardAgent=no",
                "-o",
                "ForwardX11=no",
                "-o",
                "ConnectTimeout=12",
                "-o",
                "ServerAliveInterval=15",
                host,
            ])
            .arg(script.replace("COLD", if cold { "--cold" } else { "" }))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let transfer = io::copy(
            &mut child.stdout.take().unwrap().take(archive::MAX_BYTES + 1),
            &mut incoming,
        );
        let status = child.wait()?;
        ensure!(transfer? <= archive::MAX_BYTES, "backup exceeds 128 GiB");
        ensure!(
            status.success(),
            "remote backup failed. Check SSH, artex-sbx installation and guest status"
        );
        incoming.rewind()?;
        self.import(incoming)
    }

    pub fn save(&self, source: &Path) -> Result<()> {
        ensure!(source.is_file(), "provide a regular artex-sbx .tgz file");
        self.import(File::open(source)?)
    }

    fn import(&self, mut input: File) -> Result<()> {
        let sha = digest(&mut input)?;
        let info = archive::inspect(&input).context("could not verify artex-sbx archive")?;
        info.describe()?;
        drop(info.db);
        let id = format!("{}-{sha}", info.created);
        ensure!(valid_id(&id), "invalid backup ID");
        let pass = key(self.ids()?.is_empty())?;
        self.save_checked(&mut input, &id, &pass)?;
        println!(
            "Saved {} on this Mac. No data sent to the rental.",
            &id[..29]
        );
        Ok(())
    }

    fn save_checked(&self, source: &mut File, id: &str, pass: &[u8]) -> Result<()> {
        let path = self.path(id);
        let tmp = NamedTempFile::new_in(&self.0)?;
        let existing = path.try_exists()?;
        if !existing {
            crypt(source, tmp.as_file(), pass, true)?;
            tmp.as_file().sync_all()?;
        }
        // Also verify an existing encrypted copy on repeat import.
        let mut check = tempfile::tempfile()?;
        crypt(
            &mut File::open(if existing { &path } else { tmp.path() })?,
            &check,
            pass,
            false,
        )?;
        ensure!(
            digest(&mut check)? == id[17..],
            "backup verification failed"
        );
        if !existing {
            tmp.persist_noclobber(path)?;
            File::open(&self.0)?.sync_all()?;
        }
        Ok(())
    }

    fn load(&self, wanted: &str, pass: &[u8], output: &mut File) -> Result<Info> {
        let id = self.select(wanted)?;
        crypt(&mut File::open(self.path(&id))?, output, pass, false)?;
        ensure!(digest(output)? == id[17..], "backup checksum mismatch");
        let info = archive::inspect(output)?;
        ensure!(info.created == id[..16], "backup timestamp mismatch");
        info.describe()?;
        Ok(info)
    }

    pub fn verify(&self, wanted: &str) -> Result<Info> {
        let id = self.select(wanted)?;
        self.load(&id, &key(false)?, &mut tempfile::tempfile()?)
    }

    pub fn export(&self, wanted: &str, path: &Path) -> Result<()> {
        ensure!(!path.try_exists()?, "output exists. Choose a new filename");
        let id = self.select(wanted)?;
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = NamedTempFile::new_in(dir)?;
        self.load(&id, &key(false)?, tmp.as_file_mut())?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path)?;
        println!(
            "Recovered {}. This native archive contains plaintext secrets. Keep it private.",
            path.display()
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn matches_native_tunnel_names() {
        let state = Path::new("state");
        assert_eq!(
            native_tunnel(state, "zelda"),
            Path::new("state/hosts/zelda.tunnel")
        );
        assert_ne!(native_tunnel(state, "u@box"), native_tunnel(state, "u_box"));
    }

    #[test]
    fn immutable_selection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Backups(dir.path().into());
        let first = format!("20260102T000000Z-{}", "a".repeat(64));
        let second = format!("20260103T000000Z-{}", "b".repeat(64));
        assert!(store.select("latest").is_err());
        fs::write(store.path(&second), [])?;
        fs::write(store.path(&first), [])?;
        fs::write(dir.path().join("partial"), [])?;
        assert_eq!(store.ids()?.len(), 2);
        assert_eq!(store.select("latest")?, second);
        assert_eq!(store.select(&first[..29])?, first);
        assert!(store.select("../bad").is_err());
        let clash = format!("20260103T000000Z-{}", "c".repeat(64));
        fs::write(store.path(&clash), [])?;
        assert!(store.select("latest").is_err());
        let link = format!("20260104T000000Z-{}", "d".repeat(64));
        symlink(store.path(&first), store.path(&link))?;
        assert!(store.ids().is_err());
        Ok(())
    }

    #[test]
    fn no_overwrite_or_invalid_host() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Backups(dir.path().into());
        let path = dir.path().join("existing");
        fs::write(&path, b"old")?;
        assert!(store.export("latest", &path).is_err());
        assert_eq!(fs::read(path)?, b"old");
        for host in ["", "-oProxyCommand=foo", "bad name", "bad\nhost"] {
            assert!(store.pull(host, false).is_err());
        }
        Ok(())
    }

    #[test]
    #[ignore = "uses an isolated PostgreSQL 16 fixture from tests/recovery.sh"]
    fn native_roundtrip() -> Result<()> {
        let dir =
            PathBuf::from(std::env::var_os("ARTEX_TEST_DIR").context("use tests/recovery.sh")?);
        let store = Backups(dir.clone());
        let source = dir.join("input.tgz");
        let mut file = File::open(&source)?;
        let info = archive::inspect(&file)?;
        let id = format!("{}-{}", info.created, digest(&mut file)?);
        let pass = b"synthetic-test-password";
        store.save_checked(&mut file, &id, pass)?;
        let path = store.path(&id);
        let bytes = fs::read(&path)?;
        assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o600);
        assert!(!bytes.windows(17).any(|s| s == b"NOT-TO-BE-PRINTED"));
        store.save_checked(&mut file, &id, pass)?;
        assert_eq!(bytes, fs::read(&path)?);
        let mut tmp = NamedTempFile::new_in(&dir)?;
        let restored = store.load("latest", pass, tmp.as_file_mut())?;
        let view = crate::company_view::CompanyNames::read(restored)?;
        assert_eq!(view.len(), 2);
        fs::write(dir.join("projection.sql"), view.payload())?;
        tmp.persist_noclobber(dir.join("out.tgz"))?;
        assert!(
            store
                .load("latest", b"incorrect", &mut tempfile::tempfile()?)
                .is_err()
        );
        fs::write(&path, &bytes[..bytes.len() - 5])?;
        assert!(
            store
                .load("latest", pass, &mut tempfile::tempfile()?)
                .is_err()
        );
        Ok(())
    }
}
