//! Inspect a native artex-sbx backup without unpacking any archive paths.
//! Never run SQL from the dump. pg_restore writes its script to /dev/null.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::read::MultiGzDecoder;
use std::{
    collections::HashSet,
    fs::File,
    io::{self, BufReader, Read, Seek},
    path::{Component, Path},
    process::{Command, Stdio},
};
use tar::Archive;

const REVISION: &str = "6479ed70f339057118e32b93df238850eed658b7";
pub const MAX_BYTES: u64 = 128 << 30;

pub struct Info {
    pub created: String,
    pub cold: bool,
    pub db: File,
    pub files: u64,
}

impl Info {
    pub fn describe(&self) -> Result<()> {
        println!(
            "ARTEX v0.7.1 · {} · {} · {} bytes of PostgreSQL data · {} files",
            self.created,
            if self.cold { "cold" } else { "hot" },
            self.db.metadata()?.len(),
            self.files
        );
        if !self.cold {
            println!("Hot snapshot. Files could have changed while the database was being copied.");
        }
        Ok(())
    }
}

pub fn pg_restore() -> Result<Command> {
    let path = [
        "/opt/homebrew/opt/libpq/bin/pg_restore",
        "/usr/local/opt/libpq/bin/pg_restore",
        "/opt/homebrew/bin/pg_restore",
        "/usr/local/bin/pg_restore",
        "/usr/bin/pg_restore",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file())
    .context("install PostgreSQL client tools with brew install libpq")?;
    let mut cmd = Command::new(path);
    cmd.env_clear().env("LC_ALL", "C").stderr(Stdio::null());
    Ok(cmd)
}

fn manifest(mut input: impl Read) -> Result<(String, bool)> {
    let mut text = String::new();
    input.by_ref().take(8193).read_to_string(&mut text)?;
    ensure!(text.len() <= 8192, "oversized manifest");
    let mut fields = std::collections::HashMap::new();
    for line in text.lines() {
        let (name, value) = line.split_once('=').context("invalid manifest")?;
        ensure!(
            fields.insert(name, value).is_none(),
            "repeated manifest field"
        );
    }
    ensure!(fields.get("format") == Some(&"1"), "expected format 1");
    ensure!(
        fields.get("artex_ref") == Some(&"v0.7.1"),
        "expected ARTEX v0.7.1"
    );
    let mode = match fields.get("mode").copied() {
        Some("cold") => true,
        Some("hot") => false,
        _ => bail!("missing backup mode"),
    };
    let created = fields.get("created").context("missing backup timestamp")?;
    let outer = fields.get("artex_commit");
    if let Some(commit) = outer {
        ensure!(*commit == REVISION, "unexpected ARTEX commit");
    }
    let timestamp = if outer.is_some() {
        "00000000T000000Z"
    } else {
        "0000-00-00T00:00:00Z"
    };
    ensure!(
        created.len() == timestamp.len()
            && created
                .bytes()
                .zip(timestamp.bytes())
                .all(|(c, t)| if t == b'0' {
                    c.is_ascii_digit()
                } else {
                    c == t
                }),
        "invalid backup timestamp"
    );
    Ok((created.to_string(), mode))
}

// tar stops at the first zero block. Consume the rest to check the gzip
// trailer and reject hidden/truncated data even when all entries were read.
fn finish<R: Read>(tar: Archive<R>) -> Result<()> {
    let mut reader = tar.into_inner();
    let mut buf = [0; 8192];
    let mut total = 0;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n;
        ensure!(
            buf[..n].iter().all(|&b| b == 0),
            "unexpected trailing archive data"
        );
    }
    ensure!(total >= 512 && total % 512 == 0, "incomplete tar trailer");
    Ok(())
}

fn check_files(input: impl Read) -> Result<u64> {
    let mut tar = Archive::new(input);
    let mut key = false;
    let mut data = false;
    let mut count = 0;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        let path = entry.path()?;
        let mut parts = path.components();
        ensure!(
            matches!(parts.next(), Some(Component::Normal(top)) if top == "data" || top == "keys" || top == "skills")
                && parts.all(|part| matches!(part, Component::Normal(_))),
            "invalid files.tar path"
        );
        ensure!(
            kind.is_dir() || kind.is_file(),
            "files.tar contains a link or special file"
        );
        if path == Path::new("data") && kind.is_dir() {
            data = true;
        }
        if kind.is_file() {
            count += 1;
            if path == Path::new("keys/secret.key") {
                ensure!(!key && entry.size() <= 128, "invalid key entry");
                let mut raw = zeroize::Zeroizing::new(String::new());
                entry.read_to_string(&mut raw)?;
                key = STANDARD.decode(raw.trim()).is_ok_and(|v| v.len() == 32)
                    || hex::decode(raw.trim()).is_ok_and(|v| v.len() == 32);
                ensure!(key, "invalid secret.key");
            }
        }
    }
    finish(tar)?;
    ensure!(data && key, "missing data directory or keys/secret.key");
    Ok(count)
}

fn part<R: Read>(entry: &tar::Entry<'_, R>, seen: &mut HashSet<String>) -> Result<String> {
    ensure!(
        entry.header().entry_type().is_file(),
        "expected a regular archive entry"
    );
    let name = String::from_utf8(entry.path_bytes().into_owned())?;
    ensure!(seen.insert(name.clone()), "duplicate archive member");
    Ok(name)
}

fn inner(input: impl Read) -> Result<(bool, File, u64)> {
    let mut tar = Archive::new(input);
    let (mut cold, mut db, mut files) = (None, None, None);
    let mut seen = HashSet::new();
    for entry in tar.entries()? {
        let mut entry = entry?;
        match part(&entry, &mut seen)?.as_str() {
            "MANIFEST" => cold = Some(manifest(entry)?.1),
            "db.dump" => {
                let mut dump = tempfile::tempfile()?;
                ensure!(
                    io::copy(&mut entry, &mut dump)? == entry.size(),
                    "short dump"
                );
                dump.rewind()?;
                db = Some(dump);
            }
            "files.tar" => files = Some(check_files(entry)?),
            _ => bail!("unexpected member of artex.tar"),
        }
    }
    finish(tar)?;
    Ok((
        cold.context("missing inner manifest")?,
        db.context("missing db.dump")?,
        files.context("missing files.tar")?,
    ))
}

pub fn inspect(input: impl Read) -> Result<Info> {
    let mut limited = MultiGzDecoder::new(BufReader::new(input)).take(MAX_BYTES + 1);
    let mut tar = Archive::new(&mut limited);
    let (mut outer, mut contents) = (None, None);
    let mut seen = HashSet::new();
    for entry in tar.entries()? {
        let entry = entry?;
        match part(&entry, &mut seen)?.as_str() {
            "MANIFEST" => outer = Some(manifest(entry)?),
            "artex.tar" => contents = Some(inner(entry)?),
            "artex.env" | "allow-list" => (),
            _ => bail!("unexpected backup member"),
        }
    }
    finish(tar)?;
    ensure!(limited.limit() > 0, "backup exceeds 128 GiB uncompressed");
    let (created, cold) = outer.context("missing outer manifest")?;
    ensure!(created.len() == 16, "missing ARTEX revision");
    let (inner_cold, mut db, files) = contents.context("missing artex.tar")?;
    ensure!(inner_cold == cold, "inconsistent backup mode");
    let mut header = [0; 5];
    db.read_exact(&mut header)?;
    ensure!(&header == b"PGDMP", "expected a PostgreSQL custom dump");
    db.rewind()?;
    let status = pg_restore()?
        .args(["--file=/dev/null", "--no-owner", "--no-privileges"])
        .stdin(db.try_clone()?)
        .stdout(Stdio::null())
        .status()?;
    ensure!(
        status.success(),
        "pg_restore could not read the complete dump"
    );
    db.rewind()?;
    Ok(Info {
        created,
        cold,
        db,
        files,
    })
}
