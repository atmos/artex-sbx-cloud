//! Provider machines that recently failed to boot. The cheapest offer is often
//! the same broken machine again, so new orders skip these for a day.
use crate::cloud::now;
use anyhow::{Context, Result};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

const SKIP_SECS: u64 = 24 * 3600;

/// Machine IDs and when each one last failed.
pub type Failed = BTreeMap<u64, u64>;

pub fn path(base: &Path) -> PathBuf {
    base.join("failed-machines.json")
}

pub fn load(base: &Path) -> Result<Failed> {
    let path = path(base);
    let mut failed: Failed = match fs::read(&path) {
        Ok(data) => serde_json::from_slice(&data)
            .with_context(|| format!("invalid {}. Delete it to start over", path.display()))?,
        Err(e) if e.kind() == ErrorKind::NotFound => Failed::new(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let now = now();
    failed.retain(|_, at| now.saturating_sub(*at) < SKIP_SECS);
    Ok(failed)
}

pub fn remember(base: &Path, machine: u64) -> Result<()> {
    let mut failed = load(base)?;
    failed.insert(machine, now());
    let mut file = tempfile::NamedTempFile::new_in(base)?;
    file.write_all(&serde_json::to_vec(&failed)?)?;
    file.persist(path(base))?;
    Ok(())
}

/// Drop offers on failed machines. Returns how many were dropped.
pub fn skip(offers: &mut Vec<Value>, failed: &Failed) -> usize {
    let before = offers.len();
    offers.retain(|row| {
        row["machine_id"]
            .as_u64()
            .is_none_or(|id| !failed.contains_key(&id))
    });
    before - offers.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn failed_machines_are_skipped_for_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        assert!(load(base).unwrap().is_empty());
        let old = json!({"7": now() - SKIP_SECS - 1, "8": now() - 60});
        fs::write(path(base), old.to_string()).unwrap();
        remember(base, 9).unwrap();
        let failed = load(base).unwrap();
        assert_eq!(failed.keys().copied().collect::<Vec<_>>(), [8, 9]);

        let mut offers: Vec<_> = [7, 8, 9, 10]
            .iter()
            .map(|id| json!({"id":1,"machine_id":id}))
            .collect();
        offers.push(json!({"id":2}));
        assert_eq!(skip(&mut offers, &failed), 2);
        assert_eq!(offers[0]["machine_id"], 7);
        assert_eq!(offers[1]["machine_id"], 10);
        assert_eq!(offers[2]["id"], 2);
    }

    #[test]
    fn an_unreadable_list_is_never_taken_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(path(dir.path()), "nonsense").unwrap();
        assert!(load(dir.path()).is_err());
    }
}
