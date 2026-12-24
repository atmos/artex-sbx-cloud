//! Commands for the current rental's guest firewall.
use anyhow::{Result, ensure};
use clap::Subcommand;

#[derive(Subcommand, Default)]
pub enum Network {
    /// List saved endpoints, notes and hourly budget overrides (the default).
    #[default]
    #[command(visible_alias = "ls")]
    List,
    /// Show the live nftables rules and counters.
    Show,
    /// Allow a public IPv4 destination by URL or host:port. Paths do not restrict access.
    Add {
        endpoint: String,
        /// Optional description for the list.
        note: Vec<String>,
    },
    /// Remove an endpoint. The private model gateway is required.
    #[command(visible_aliases = ["remove", "del", "delete"])]
    Rm { endpoint: String },
    /// Set the hourly upload limit for an entry, remove it, or restore the default.
    Budget {
        endpoint: String,
        #[arg(value_name = "MB|none|default", value_parser = budget)]
        limit: String,
    },
    /// Resolve names again and reload the firewall and guest host names.
    Apply,
    /// Check TCP reachability from the guest. Defaults to all entries and a blocked control.
    Test { endpoints: Vec<String> },
}

pub fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn budget(s: &str) -> Result<String, String> {
    match s {
        "none" | "default" => Ok(s.into()),
        _ => s
            .parse::<u32>()
            .map(|n| n.to_string())
            .map_err(|_| "expected whole MB per hour, none, or default".into()),
    }
}

// The host is authoritative for endpoint parsing. Drop anything outside
// the authority here so URL credentials and query tokens never reach it.
fn destination(s: String) -> Result<String> {
    let start = ["http://", "https://", "tcp://"]
        .into_iter()
        .find(|scheme| s.starts_with(scheme))
        .map_or(0, str::len);
    let authority = s[start..].split(['/', '?', '#']).next().unwrap_or_default();
    ensure!(
        !authority.is_empty() && !authority.contains('@'),
        "supply a host without credentials"
    );
    Ok(s[..start + authority.len()].into())
}

impl Network {
    pub fn args(self) -> Result<Vec<String>> {
        let args = match self {
            Self::List => vec!["list".into()],
            Self::Show => vec!["show".into()],
            Self::Add { endpoint, note } => {
                vec!["add".into(), destination(endpoint)?, note.join(" ")]
            }
            Self::Rm { endpoint } => vec!["rm".into(), destination(endpoint)?],
            Self::Budget { endpoint, limit } => {
                vec!["budget".into(), destination(endpoint)?, limit]
            }
            Self::Apply => vec!["apply".into()],
            Self::Test { endpoints } => {
                let mut args = vec!["test".into()];
                for endpoint in endpoints {
                    args.push(destination(endpoint)?);
                }
                args
            }
        };
        ensure!(
            args.iter().all(|s| !s.contains(char::is_control)),
            "endpoints and notes must be single lines without control characters"
        );
        Ok(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Cli};
    use clap::Parser;

    fn parse(args: &[&str]) -> Result<Vec<String>> {
        let cli =
            Cli::try_parse_from(std::iter::once("artex-sbx-cloud").chain(args.iter().copied()))?;
        let Action::NetworkAllowList { action } = cli.command else {
            panic!("expected network command")
        };
        action.unwrap_or_default().args()
    }

    #[test]
    fn native_commands_and_aliases() {
        for alias in ["network-allow-list", "allow-list", "al"] {
            assert_eq!(parse(&[alias]).unwrap(), ["list"]);
            assert_eq!(parse(&[alias, "ls"]).unwrap(), ["list"]);
            for verb in ["list", "show", "apply", "test"] {
                assert_eq!(parse(&[alias, verb]).unwrap(), [verb]);
            }
        }
        for verb in ["rm", "remove", "delete", "del"] {
            assert_eq!(
                parse(&["al", verb, "example.org:443"]).unwrap(),
                ["rm", "example.org:443"]
            );
        }
        assert_eq!(
            parse(&["al", "add", "https://example.org", "some", "note"]).unwrap(),
            ["add", "https://example.org", "some note"]
        );
        assert_eq!(
            parse(&["al", "add", "https://example.org"]).unwrap(),
            ["add", "https://example.org", ""]
        );
        assert_eq!(
            parse(&["al", "test", "example.org:443", "https://example.com"]).unwrap(),
            ["test", "example.org:443", "https://example.com"]
        );
    }

    #[test]
    fn logs_name_their_source_and_bound_the_lines() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(["artex-sbx-cloud", "logs"].iter().chain(args))
                .map(|cli| match cli.command {
                    Action::Logs { lines, .. } => lines,
                    _ => panic!("expected logs"),
                })
                .ok()
        };
        assert_eq!(parse(&["--connections"]), Some(40));
        assert_eq!(parse(&["--connections", "-n", "100"]), Some(100));
        for args in [
            &[][..],
            &["--connections", "-n", "0"],
            &["--connections", "-n", "10001"],
            &["--connections", "-n", "1;id"],
        ] {
            assert_eq!(parse(args), None);
        }
    }

    #[test]
    fn url_secrets_stay_off_the_rental() {
        assert_eq!(
            parse(&["al", "add", "https://example.org/page?token=secret"]).unwrap(),
            ["add", "https://example.org", ""]
        );
        let error = parse(&["al", "test", "http://user:secret@example.org"]).unwrap_err();
        assert!(!error.to_string().contains("secret"));
        assert_eq!(
            destination("example.org:443?next=https://private".into()).unwrap(),
            "example.org:443"
        );
    }

    #[test]
    fn validates_budget_and_argument_boundaries_offline() {
        for value in ["0", "50", "default", "none"] {
            assert_eq!(
                parse(&["al", "budget", "example.com:443", value]).unwrap(),
                ["budget", "example.com:443", value]
            );
        }
        for value in ["-1", "1.2", "", "500MB", "4294967296"] {
            assert!(parse(&["al", "budget", "example.com:443", value]).is_err());
        }
        for args in [
            &["al", "add"][..],
            &["al", "rm", "a:1", "b:2"],
            &["al", "show", "extra"],
            &["al", "add", "example.com:443", "bad\tnote"],
            &["al", "test", "a:1\nb:2"],
        ] {
            assert!(parse(args).is_err());
        }
    }
}
