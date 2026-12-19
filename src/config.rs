//! Create private cloud settings from a template or an explicit TOML import.
//! A typed import drops unrelated tables, comments and unknown fields at every level.
use crate::duration::Dur;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Longest rental the client will order. The template's default is two hours.
pub const MAX_DEADLINE_SECS: u64 = 48 * 3600;

#[derive(Serialize, Deserialize)]
pub struct Config {
    pub model: String,
    #[serde(default)]
    pub provider: Provider,
    pub r2: Bucket,
    pub timeouts: Timeouts,
    #[serde(default)]
    pub model_server: ModelServer,
    pub artifacts: Artifacts,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Provider {
    pub name: String,
    pub image: String,
    pub disk_gb: u64,
    pub min_gpu_ram_gb: f64,
    pub min_ram_gb: f64,
    pub max_dph: f64,
    pub min_reliability: f64,
    pub avoid_gpus: Vec<String>,
}

impl Default for Provider {
    fn default() -> Self {
        Self {
            name: "vast".into(),
            image: "docker.io/vastai/kvm:ubuntu_cli_22.04-2025-11-21".into(),
            disk_gb: 120,
            min_gpu_ram_gb: 45.0,
            min_ram_gb: 64.0,
            max_dph: 2.0,
            min_reliability: 0.98,
            avoid_gpus: vec![],
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Bucket {
    pub account_id: String,
    pub bucket: String,
}

#[derive(Serialize, Deserialize)]
pub struct Timeouts {
    pub instance_deadline: Dur,
    pub signed_url: Dur,
}

#[derive(Default, Serialize, Deserialize)]
pub struct ModelServer {
    pub parallel: Option<u8>,
    pub drafting: Option<String>,
    pub kv: Option<String>,
    pub context: Option<u32>,
    repo: Option<String>,
    quant: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Artifacts {
    pub engine_image: Artifact,
    pub model: Artifact,
    pub litellm_image: Artifact,
}

#[derive(Serialize, Deserialize)]
pub struct Artifact {
    pub name: String,
    pub key: String,
    pub sha256: String,
    pub size: u64,
}

pub fn path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("ARTEX_SBX_CLOUD_CONFIG").filter(|v| !v.is_empty()) {
        return Ok(path.into());
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .context("HOME is unset")?;
    Ok(PathBuf::from(home).join(".config/artex-sbx-cloud/config.toml"))
}

fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:".contains(&b))
}

impl Config {
    fn parse(text: &str) -> Result<Self> {
        // TOML diagnostics can include complete input lines. Report a location
        // without echoing a possibly private value.
        let config: Self = toml::from_str(text).map_err(|err: toml::de::Error| {
            let offset = err.span().map_or(0, |span| span.start);
            let line = text.as_bytes()[..offset].iter().filter(|&&c| c == b'\n').count() + 1;
            anyhow::anyhow!("invalid or missing settings near line {line} (check model, r2, timeouts and artifacts)")
        })?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        ensure!(identifier(&self.model), "invalid model name");
        let provider = &self.provider;
        ensure!(
            provider.name == "vast" && identifier(&provider.image),
            "invalid Vast provider or image"
        );
        ensure!(
            provider.disk_gb > 0 && provider.disk_gb <= u64::MAX - 30,
            "invalid provider.disk_gb"
        );
        for (name, value) in [
            ("min_gpu_ram_gb", provider.min_gpu_ram_gb),
            ("min_ram_gb", provider.min_ram_gb),
            ("max_dph", provider.max_dph),
        ] {
            ensure!(value.is_finite() && value > 0.0, "invalid provider.{name}");
        }
        ensure!(
            (0.0..1.0).contains(&provider.min_reliability),
            "invalid provider.min_reliability"
        );
        ensure!(hex(&self.r2.account_id, 32), "invalid r2.account_id");
        let bucket = &self.r2.bucket;
        ensure!(
            (3..=63).contains(&bucket.len())
                && bucket
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                && !bucket.starts_with('-')
                && !bucket.ends_with('-'),
            "invalid r2.bucket"
        );
        let time = &self.timeouts;
        ensure!(
            time.instance_deadline.secs() > 60 && self.compute_ceiling().is_finite(),
            "invalid instance deadline or cost limit"
        );
        ensure!(
            time.instance_deadline.secs() <= MAX_DEADLINE_SECS,
            "instance_deadline can be at most 48h"
        );
        ensure!(
            (1..=604800).contains(&time.signed_url.secs())
                && time.signed_url <= time.instance_deadline,
            "signed_url must be positive and fit within the deadline and seven days"
        );
        let model = &self.model_server;
        ensure!(
            model.context.is_none_or(|n| (32768..=1048576).contains(&n)),
            "invalid model_server.context"
        );
        ensure!(
            model.parallel.is_none_or(|n| (1..=8).contains(&n)),
            "invalid model_server.parallel"
        );
        ensure!(
            matches!(model.drafting.as_deref(), None | Some("off" | "mtp")),
            "invalid model_server.drafting"
        );
        ensure!(
            matches!(
                model.kv.as_deref(),
                None | Some("f16" | "q8_0" | "q5_1" | "q5_0" | "q4_1" | "q4_0")
            ),
            "invalid model_server.kv"
        );
        ensure!(
            model.repo.as_deref().is_none_or(identifier)
                && model.quant.as_deref().is_none_or(identifier),
            "invalid model provenance"
        );
        for (name, artifact) in [
            ("model", &self.artifacts.model),
            ("engine_image", &self.artifacts.engine_image),
            ("litellm_image", &self.artifacts.litellm_image),
        ] {
            ensure!(
                hex(&artifact.sha256, 64)
                    && artifact.sha256.bytes().any(|b| b != b'0')
                    && artifact.size > 0,
                "missing or invalid checksum or size for artifacts.{name}"
            );
            ensure!(
                identifier(&artifact.name)
                    && !artifact.name.contains('/')
                    && !matches!(artifact.name.as_str(), "." | "..")
                    && !artifact
                        .key
                        .split('/')
                        .any(|s| matches!(s, "" | "." | ".."))
                    && !artifact.key.contains(['?', '#', '\\'])
                    && !artifact.key.contains(char::is_control),
                "invalid file name or object key for artifacts.{name}"
            );
        }
        Ok(())
    }

    pub fn compute_ceiling(&self) -> f64 {
        self.provider.max_dph * self.timeouts.instance_deadline.secs() as f64 / 3600.0
    }

    fn encode(&self) -> Result<String> {
        let text = toml::to_string_pretty(self).context("could not encode settings")?;
        Ok(format!(
            "# artex-sbx-cloud. Keep credentials in Keychain or the environment.\n{text}"
        ))
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).with_context(|| {
            format!(
                "cannot read {}. Run artex-sbx-cloud init to create a settings file",
                path.display()
            )
        })?;
        let config = Self::parse(&text)?;
        // The import ignores extra fields. An ordinary load rejects them to
        // catch misspellings, especially a mistakenly ignored price limit.
        let input: toml::Table =
            toml::from_str(&text).map_err(|_| anyhow::anyhow!("invalid cloud settings"))?;
        let schema = toml::Value::try_from(&config)?;
        ensure!(
            known_keys(&toml::Value::Table(input), &schema),
            "unknown cloud settings. Check the field names in {}",
            path.display()
        );
        Ok(config)
    }
}

fn known_keys(input: &toml::Value, schema: &toml::Value) -> bool {
    input.as_table().is_none_or(|fields| {
        fields.iter().all(|(name, value)| {
            schema
                .get(name)
                .is_some_and(|expected| known_keys(value, expected))
        })
    })
}

pub fn init(source: Option<&Path>, dest: &Path) -> Result<bool> {
    let safe = if let Some(source) = source {
        let text = fs::read_to_string(source)
            .with_context(|| format!("cannot read {}", source.display()))?;
        Config::parse(&text)?.encode()?
    } else {
        include_str!("../config.example.toml").to_owned()
    };
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if let Ok(meta) = fs::symlink_metadata(dest) {
        if meta.is_file()
            && meta.permissions().mode() & 0o077 == 0
            && fs::read_to_string(dest)? == safe
        {
            return Ok(false);
        }
        bail!("{} already exists. Left it unchanged", dest.display());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    tmp.write_all(safe.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(dest)
        .context("cannot create cloud settings without overwriting a file")?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    #[test]
    fn template_defaults_to_two_hours() {
        let text: toml::Table = include_str!("../config.example.toml").parse().unwrap();
        assert_eq!(text["timeouts"]["instance_deadline"].as_str(), Some("2h"));
    }
}
