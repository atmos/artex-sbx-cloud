//! The guest's connection log, and this Mac's copy of it. The rental's copy is
//! lost with the rental, so commands that reach a ready preview refresh ours.
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// The most the host accepts in one request. See connection_log in network.sh.
pub const MAX_LINES: &str = "99999";
pub const MAX_BYTES: u64 = 16 << 20;
/// Teardown waits for this at most, so a stuck host cannot keep billing.
pub const TIME_LIMIT: Duration = Duration::from_secs(30);

/// Run a command that may hang or never stop talking.
pub fn bounded(
    mut cmd: Command,
    input: Vec<u8>,
    limit: Duration,
    max: u64,
) -> Result<(ExitStatus, Vec<u8>)> {
    let end = Instant::now() + limit;
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    // The command may exit without reading all of it. Its status says so.
    thread::spawn(move || stdin.write_all(&input));
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut out = Vec::new();
        let read = stdout.take(max + 1).read_to_end(&mut out);
        let _ = send.send(read.map(|_| out));
    });
    let result = (|| {
        let out = receive
            .recv_timeout(limit)
            .ok()
            .context("timed out")?
            .context("connection interrupted")?;
        ensure!(out.len() as u64 <= max, "unexpectedly large reply");
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok((status, out));
            }
            ensure!(Instant::now() < end, "timed out");
            thread::sleep(Duration::from_millis(20));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

/// Keep only log lines: time, verdict, protocol, destination. Notices from the
/// host and anything that could drive a terminal are left out.
pub fn parse(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            fields.len() == 4
                && fields[0].starts_with(|c: char| c.is_ascii_digit())
                && matches!(fields[1], "allowed" | "blocked")
                && line.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
        })
        .map(str::to_owned)
        .collect()
}

/// The host may have rotated out lines this Mac already has. Keep those, and
/// join the two where the end of the old copy meets the start of the new one.
fn merge(mut old: Vec<String>, new: Vec<String>) -> Vec<String> {
    let keep = (0..old.len())
        .find(|&i| new.starts_with(&old[i..]))
        .unwrap_or(old.len());
    old.truncate(keep);
    old.extend(new);
    old
}

pub fn path(base: &Path, label: &str) -> PathBuf {
    base.join("logs").join(label).join("connections.log")
}

/// Returns every line saved for this rental, including earlier ones.
pub fn save(base: &Path, label: &str, new: Vec<String>) -> Result<Vec<String>> {
    let path = path(base, label);
    let dir = path.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let old = match fs::read_to_string(&path) {
        Ok(text) => text.lines().map(str::to_owned).collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
        Err(e) => bail!("cannot read the saved copy: {e}"),
    };
    let lines = merge(old, new);
    // Created readable by this user alone, then moved over the old copy whole.
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    for line in &lines {
        writeln!(file, "{line}")?;
    }
    file.as_file().sync_all()?;
    file.persist(&path)?;
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn lines(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_stuck_or_endless_host_is_cut_off() {
        let sh = |script: &str| {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", script]);
            cmd
        };
        let limit = Duration::from_millis(300);
        let start = Instant::now();
        assert!(bounded(sh("exec sleep 20"), vec![], limit, 10).is_err());
        assert!(bounded(sh("exec >&-; exec sleep 20"), vec![], limit, 10).is_err());
        // More input than a pipe holds, to a command that never reads it.
        assert!(bounded(sh("exec sleep 20"), vec![0; 1 << 20], limit, 10).is_err());
        assert!(start.elapsed() < Duration::from_secs(10));
        let long = Duration::from_secs(10);
        assert!(bounded(sh("exec yes"), vec![], long, 10).is_err());
        let (status, out) = bounded(sh("cat; exit 3"), b"hello".to_vec(), long, 10).unwrap();
        assert_eq!((status.code(), out.as_slice()), (Some(3), &b"hello"[..]));
    }

    #[test]
    fn only_log_lines_are_kept() {
        let good = "2026-12-23T10:00:00+0000  allowed  TCP  10.242.169.3:4000";
        let text = format!(
            "warning: something\n{good}\nno connection is in the kernel's log\n2026  blocked  TCP  \x1b[2J\n2026  other  TCP  1.1.1.1:1\n"
        );
        assert_eq!(parse(&text), [good]);
    }

    #[test]
    fn saved_lines_outlive_the_host_log() {
        let base = tempfile::tempdir().unwrap();
        let save = |new: &[&str]| save(base.path(), "artex-ui-1", lines(new)).unwrap();
        assert_eq!(save(&["a", "b", "b"]), ["a", "b", "b"]);
        assert_eq!(save(&["a", "b", "b", "b"]), ["a", "b", "b", "b"]);
        // Rotated, then rotated past everything saved, then emptied.
        assert_eq!(save(&["b", "b", "b", "c"]), ["a", "b", "b", "b", "c"]);
        assert_eq!(save(&["e"]), ["a", "b", "b", "b", "c", "e"]);
        assert_eq!(save(&[]), ["a", "b", "b", "b", "c", "e"]);
        let path = path(base.path(), "artex-ui-1");
        assert_eq!(fs::read_to_string(&path).unwrap(), "a\nb\nb\nb\nc\ne\n");
        let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
    }
}
