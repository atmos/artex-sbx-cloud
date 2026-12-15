//! Offline doctor only asks for metadata. Online checks read credentials on demand.
use anyhow::{Context, Result, ensure};
use std::process::{Command, Stdio};

pub const SERVICE: &str = "artex-sbx-cloud";
const ITEMS: [(&str, &str); 3] = [
    ("vast-api-key", "ARTEX_SBX_CLOUD_PROVIDER_API_KEY"),
    ("r2-access-key-id", "ARTEX_SBX_CLOUD_R2_ACCESS_KEY_ID"),
    (
        "r2-secret-access-key",
        "ARTEX_SBX_CLOUD_R2_SECRET_ACCESS_KEY",
    ),
];

fn metadata(account: &str) -> Result<bool> {
    let status = command("/usr/bin/security")
        .args(["find-generic-password", "-s", SERVICE, "-a", account])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("cannot check macOS Keychain metadata")?;
    Ok(status.success())
}

pub fn doctor() -> Result<()> {
    let mut missing = false;
    for (account, variable) in ITEMS {
        if std::env::var(variable).is_ok_and(|v| !v.trim().is_empty()) {
            println!("  {account:<22} {variable}");
        } else if metadata(account)? {
            println!("  {account:<22} {SERVICE} Keychain entry");
        } else {
            missing = true;
            println!(
                "  {account:<22} missing or inaccessible. Set {variable} or add a Keychain entry"
            );
        }
    }
    ensure!(
        !missing,
        "missing credentials for the {SERVICE} Keychain service"
    );
    println!("Credential sources found. No passwords read or API calls made.");
    Ok(())
}

pub struct Secret(String);
impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

pub fn read(item: usize) -> Result<Secret> {
    let (account, variable) = ITEMS[item];
    let value = match std::env::var(variable) {
        Ok(s) if !s.trim().is_empty() => s,
        _ => {
            let out = command("/usr/bin/security")
                .args(["find-generic-password", "-s", SERVICE, "-a", account, "-w"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .context("Keychain unavailable")?;
            ensure!(
                out.status.success(),
                "cannot read {account} from the {SERVICE} Keychain service. Set {variable} or add the Keychain entry"
            );
            String::from_utf8(out.stdout)
                .map_err(|_| anyhow::anyhow!("invalid Keychain item for {account}"))?
        }
    };
    let s = value.trim();
    ensure!(
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\')),
        "invalid credential for {account}"
    );
    Ok(Secret(s.to_string()))
}

/// Do not pass any credential overrides to child processes.
pub fn command(path: &str) -> Command {
    let mut cmd = Command::new(path);
    for (_, v) in ITEMS {
        cmd.env_remove(v);
    }
    cmd
}
