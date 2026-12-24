//! A local-only credential boundary for provider checks and signed object requests.
use crate::{
    config::{Artifact, Config, Provider},
    credentials::{self, Secret},
    machines, r2,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    io::Write,
    process::Stdio,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn request(settings: &str, head: bool) -> Result<(u16, Vec<u8>)> {
    // All authentication travels over stdin. Ignore .curlrc, do not follow
    // redirects, and never include a provider's response body in diagnostics.
    let mut cmd = credentials::command("/usr/bin/curl");
    cmd.args([
        "-q",
        "--silent",
        "--proto",
        "=https",
        "--connect-timeout",
        "12",
        "--max-time",
        "45",
        "--write-out",
        "\n%{http_code}",
        "--config",
        "-",
    ]);
    if head {
        cmd.arg("--head");
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child.stdin.take().unwrap().write_all(settings.as_bytes());
    let out = child.wait_with_output()?;
    written?;
    ensure!(
        out.status.success(),
        "HTTPS request failed ({})",
        out.status
    );
    let mut parts = out.stdout.rsplitn(2, |b| *b == b'\n');
    let status = parts.next().context("missing HTTP status")?;
    let body = parts.next().context("missing response")?;
    Ok((std::str::from_utf8(status)?.parse()?, body.to_vec()))
}

pub fn vast(key: &Secret, method: &str, path: &str, data: Option<Value>) -> Result<Value> {
    ensure!(
        path.starts_with("/api/") && !path.contains(['\n', '\r', '"', '\\']),
        "invalid provider path"
    );
    let mut cfg = format!(
        "url = \"https://console.vast.ai{path}\"\nrequest = \"{method}\"\nheader = \"Authorization: Bearer {}\"\nheader = \"Accept: application/json\"\nuser-agent = \"artex-sbx-cloud\"\n",
        key.expose()
    );
    if let Some(data) = data {
        let encoded = serde_json::to_string(&data.to_string())?;
        cfg.push_str(&format!(
            "header = \"Content-Type: application/json\"\ndata-binary = {encoded}\n"
        ));
    }
    let (status, body) = request(&cfg, false).context("cannot reach Vast.ai")?;
    if status == 404 && method == "GET" && path.starts_with("/api/v0/instances/") {
        return Ok(json!({"instances":null}));
    }
    if method == "DELETE" && (status == 204 || status == 404 || status == 200 && body.is_empty()) {
        return Ok(json!({}));
    }
    ensure!(
        (200..300).contains(&status),
        "Vast.ai {method} {path} returned HTTP {status}"
    );
    let reply: Value = serde_json::from_slice(&body)
        .map_err(|_| anyhow::anyhow!("unreadable provider response"))?;
    ensure!(
        reply["success"] != false,
        "Vast.ai declined {method} {path}"
    );
    Ok(reply)
}

pub fn url(
    cfg: &Config,
    artifact: &Artifact,
    id: &Secret,
    secret: &Secret,
    method: &str,
) -> Result<String> {
    r2::presign(
        method,
        &r2::PresignRequest {
            host: &format!("{}.r2.cloudflarestorage.com", cfg.r2.account_id),
            path: &format!("/{}/{}", cfg.r2.bucket, artifact.key),
            region: "auto",
            service: "s3",
            access_key_id: id.expose(),
            secret_access_key: secret.expose(),
            expires_secs: cfg.timeouts.signed_url.secs().min(if method == "HEAD" {
                120
            } else {
                604800
            }),
            timestamp: now(),
        },
    )
}

pub fn objects(cfg: &Config, id: &Secret, secret: &Secret) -> Result<()> {
    for (label, a) in [
        ("Model", &cfg.artifacts.model),
        ("Engine", &cfg.artifacts.engine_image),
        ("Gateway", &cfg.artifacts.litellm_image),
    ] {
        let link = url(cfg, a, id, secret, "HEAD")?;
        let (status, headers) = request(&format!("url = \"{link}\"\n"), true)
            .with_context(|| format!("cannot reach R2 for {label}"))?;
        ensure!(status == 200, "R2 {label} metadata returned HTTP {status}");
        let headers = String::from_utf8_lossy(&headers);
        let size = headers
            .lines()
            .rev()
            .filter_map(|s| s.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.trim().parse::<u64>().ok());
        ensure!(
            size == Some(a.size),
            "{label} size does not match the configured pin"
        );
        println!("{label:<12}R2 size matches ({} bytes)", a.size);
    }
    Ok(())
}

pub fn offers(key: &Secret, p: &Provider) -> Result<Vec<Value>> {
    let data = json!({
        "verified":{"eq":true},"external":{"eq":false},"rentable":{"eq":true},
        "cpu_arch":{"in":["amd64"]},"vms_enabled":{"eq":true},"num_gpus":{"eq":"1"},
        "gpu_ram":{"gte":p.min_gpu_ram_gb*1000.0},"cpu_ram":{"gte":p.min_ram_gb*1000.0},
        "reliability":{"gt":p.min_reliability.to_string()},"disk_space":{"gte":(p.disk_gb+30).to_string()},
        "order":[["dph_total","asc"]],"type":"on-demand","limit":20,"allocated_storage":p.disk_gb as f64
    });
    let json = vast(key, "POST", "/api/v0/bundles/", Some(data))?;
    let mut offers: Vec<_> = json["offers"]
        .as_array()
        .context("no offer list")?
        .iter()
        .filter(|row| {
            row["id"].as_u64().is_some()
                && row["dph_total"]
                    .as_f64()
                    .is_some_and(|n| n > 0.0 && n <= p.max_dph)
                && row["gpu_name"].as_str().is_some_and(|name| {
                    !p.avoid_gpus.iter().any(|avoid| {
                        !avoid.trim().is_empty()
                            && name.to_lowercase().contains(&avoid.to_lowercase())
                    })
                })
                && row["gpu_ram"]
                    .as_f64()
                    .is_some_and(|v| v >= p.min_gpu_ram_gb * 1000.0)
                && row["cpu_ram"]
                    .as_f64()
                    .is_some_and(|v| v >= p.min_ram_gb * 1000.0)
                && row["disk_space"]
                    .as_f64()
                    .is_none_or(|v| v >= (p.disk_gb + 30) as f64)
                && row["reliability2"]
                    .as_f64()
                    .is_none_or(|v| v > p.min_reliability)
        })
        .cloned()
        .collect();
    offers.sort_by(|a, b| {
        a["dph_total"]
            .as_f64()
            .unwrap()
            .total_cmp(&b["dph_total"].as_f64().unwrap())
    });
    Ok(offers)
}

/// GPU name and memory from an offer, safe to print. Vast.ai reports MB.
pub fn gpu(offer: &Value) -> String {
    let name = offer["gpu_name"]
        .as_str()
        .unwrap_or("unknown GPU")
        .chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .take(48)
        .collect::<String>();
    match offer["gpu_ram"].as_f64() {
        Some(mb) => format!("{name}, {:.0} GB VRAM", mb / 1000.0),
        None => format!("{name}, VRAM not reported"),
    }
}

pub fn preflight(cfg: &Config, failed: &machines::Failed) -> Result<()> {
    let key = credentials::read(0)?;
    let mut offers = offers(&key, &cfg.provider)?;
    let skipped = machines::skip(&mut offers, failed);
    println!("Vast.ai     {} matching offers", offers.len());
    if skipped > 0 {
        println!("Skipped     {skipped} more on machines that recently failed to boot");
    }
    if let Some(o) = offers.first() {
        println!(
            "Best price  {} at ${:.2}/h",
            gpu(o),
            o["dph_total"].as_f64().unwrap()
        );
    }
    objects(cfg, &credentials::read(1)?, &credentials::read(2)?)?;
    println!("No rental created.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_show_gpu_name_and_memory() {
        assert_eq!(
            gpu(&json!({"gpu_name":"L40\u{1b}","gpu_ram":46068})),
            "L40, 46 GB VRAM"
        );
        assert_eq!(gpu(&json!({"gpu_name":"L40"})), "L40, VRAM not reported");
    }
}
