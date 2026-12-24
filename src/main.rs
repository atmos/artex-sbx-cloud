mod archive;
mod backups;
mod cloud;
mod company_view;
mod config;
mod connections;
mod credentials;
mod duration;
mod machines;
mod network;
mod r2;
mod remote;
mod rental;

use anyhow::Result;
use backups::Backups;
use clap::{Parser, Subcommand};
use company_view::CompanyNames;
use config::Config;
use std::{fs::File, path::PathBuf};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Save an encrypted, versioned artex-sbx backup on this Mac.
    Backup {
        /// Import an existing native .tgz on this Mac.
        #[arg(required_unless_present = "host", conflicts_with = "host")]
        file: Option<PathBuf>,
        /// Request a native backup over SSH from your own artex-sbx host.
        #[arg(long)]
        host: Option<String>,
        /// Stop and restart ARTEX services for a consistent snapshot.
        #[arg(long, requires = "host")]
        cold: bool,
    },
    /// Show local snapshots, newest first.
    Backups,
    /// Check a native archive or an encrypted backup without starting a server.
    Verify {
        /// Local backup ID or "latest".
        #[arg(default_value = "latest", conflicts_with = "file")]
        id: String,
        /// Check a native .tgz without saving it.
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Recover a native .tgz on this Mac. Never writes to a running instance.
    Restore {
        /// Local backup ID or "latest".
        #[arg(default_value = "latest")]
        id: String,
        /// New, unencrypted archive for artex-sbx restore.
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Create a private settings file without overwriting an existing one.
    Init {
        /// Import supported settings from a TOML file instead of writing a template.
        #[arg(long, value_name = "FILE")]
        from: Option<PathBuf>,
    },
    /// Validate settings and locate the credential sources without reading passwords.
    Doctor {
        /// Check R2 object sizes and Vast offers with the configured credentials.
        #[arg(long)]
        online: bool,
    },
    /// Show this workstation's active rental and expiry.
    Status,
    /// Manage outbound TCP access for the active preview guest.
    #[command(visible_aliases = ["allow-list", "al"],
        after_help = "Run without a subcommand to list entries. Changes apply immediately to this rental.\nThe private model gateway stays enabled. Additional destinations must use public IPv4.")]
    NetworkAllowList {
        #[command(subcommand)]
        action: Option<network::Network>,
    },
    /// Show what the active preview guest connected to, or was refused.
    #[command(
        after_help = "Times are the rental's. `allowed` means the firewall let it through, not that the\nother end answered. The log is rate limited. Each run also updates\nthe copy on this Mac, which outlives the rental."
    )]
    Logs {
        /// Each new allowed connection and each blocked packet, oldest first.
        #[arg(long, required = true)]
        connections: bool,
        /// Show at most this many of the latest lines.
        #[arg(short = 'n', long, default_value_t = 40, value_parser = clap::value_parser!(u32).range(1..=10000))]
        lines: u32,
    },
    /// Show the first-login token in this terminal.
    Token,
    /// Overwrite this workstation's rental data, then delete the rental.
    Destroy {
        #[arg(long)]
        yes: bool,
    },
    /// Open or rent one UI-only preview: two hours by default, at most 48.
    Up {
        /// Show the limits and optional name count without contacting a provider.
        #[arg(long)]
        dry_run: bool,
        /// Opt in to showing company display names from a backup ID or "latest".
        #[arg(long, value_name = "ID", conflicts_with = "yes")]
        company_names_from: Option<String>,
        /// Approve a single order up to the supplied compute cap.
        #[arg(long, requires = "max_spend", conflicts_with = "dry_run")]
        yes: bool,
        /// Maximum compute charge for this one rental, excluding bandwidth.
        #[arg(long)]
        max_spend: Option<f64>,
        /// Do not extend the test beyond this Unix timestamp.
        #[arg(long)]
        until: Option<u64>,
        /// Exclude offers whose GPU name contains this string.
        #[arg(long)]
        avoid_gpu: Option<String>,
    },
}

fn summary(cfg: &Config) {
    println!("Model       {}", cfg.model);
    println!(
        "Context     {} tokens",
        cfg.model_server.context.unwrap_or(262144)
    );
    println!("GPU memory  at least {} GB", cfg.provider.min_gpu_ram_gb);
    println!(
        "Limits      ${:.2}/h for {} · up to ${:.2} compute for one rental, bandwidth extra",
        cfg.provider.max_dph,
        cfg.timeouts.instance_deadline,
        cfg.compute_ceiling()
    );
    println!("Artifacts   model, llama.cpp and LiteLLM pins are configured");
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let path = config::path()?;
    match cli.command {
        Action::Backup { file, host, cold } => {
            let backups = Backups::open()?;
            match host {
                Some(host) => backups.pull(&host, cold)?,
                None => backups.save(&file.expect("file required without --host"))?,
            }
        }
        Action::Backups => Backups::open()?.list()?,
        Action::Verify { id, file } => {
            if let Some(file) = file {
                archive::inspect(File::open(file)?)?.describe()?;
            } else {
                Backups::open()?.verify(&id)?;
            }
            println!("Archive and PostgreSQL dump readable. No SQL executed.");
        }
        Action::Restore { id, output } => Backups::open()?.export(&id, &output)?,
        Action::Init { from } => {
            let created = config::init(from.as_deref(), &path)?;
            let result = if created {
                "Created"
            } else {
                "Already current"
            };
            println!("{result}  {}", path.display());
            if from.is_some() {
                println!("Source unchanged. No credentials copied.");
            } else {
                println!(
                    "Fill in the model, R2 bucket and artifact details, then run artex-sbx-cloud doctor."
                );
            }
        }
        Action::Doctor { online } => {
            let cfg = Config::load(&path)?;
            println!("Config      {}", path.display());
            summary(&cfg);
            if online {
                cloud::preflight(&cfg, &rental::Store::open()?.failed_machines()?)?;
            } else {
                credentials::doctor()?;
            }
        }
        Action::Up {
            dry_run,
            company_names_from,
            yes,
            max_spend,
            until,
            avoid_gpu,
        } => {
            let mut cfg = Config::load(&path)?;
            if let Some(g) = avoid_gpu {
                cfg.provider.avoid_gpus.push(g);
            }
            let names = company_names_from
                .map(|id| CompanyNames::read(Backups::open()?.verify(&id)?))
                .transpose()?;
            if dry_run {
                summary(&cfg);
                if let Some(names) = names {
                    println!(
                        "Preview      {} company names only. No data sent.",
                        names.len()
                    );
                }
                println!("Dry run. No provider requests or rentals.");
            } else {
                rental::Store::open()?.up(&cfg, yes, max_spend, until, names.as_ref())?;
            }
        }
        Action::Status => rental::Store::open()?.status(false)?,
        Action::NetworkAllowList { action } => {
            let args = action.unwrap_or_default().args()?;
            rental::Store::open()?.network(&args)?;
        }
        Action::Logs { lines, .. } => {
            rental::Store::open()?.connections(lines as usize)?;
        }
        Action::Token => rental::Store::open()?.status(true)?,
        Action::Destroy { yes } => {
            let store = rental::Store::open()?;
            store.lock()?;
            if let Some(mut job) = store.load()? {
                store.destroy(&credentials::read(0)?, &mut job, yes)?;
            } else {
                println!("No active rental.");
            }
        }
    }
    Ok(())
}
