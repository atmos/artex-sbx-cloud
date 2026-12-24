//! A single active verification rental. Persist the ownership label before
//! placing an order and the instance id before waiting for the first SSH.
use crate::{
    cloud::{self, now, vast},
    company_view::CompanyNames,
    config::{Config, MAX_DEADLINE_SECS},
    connections,
    credentials::{self, Secret},
    machines,
    remote::{self, Host},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, IsTerminal, Read, Write},
    net::Ipv4Addr,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    thread,
    time::Duration,
};

#[derive(Serialize, Deserialize)]
pub struct Job {
    pub label: String,
    id: Option<u64>,
    key_id: Option<u64>,
    /// Missing on older rentals, or when the offer didn't name its machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    machine: Option<u64>,
    pub deadline: u64,
    rate: f64,
    ip: Option<Ipv4Addr>,
    port: Option<u16>,
    pub local_port: Option<u16>,
    /// Missing on older rentals and until the first explicit network edit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    network_hash: Option<String>,
    armed: bool,
    started: bool,
}

impl Job {
    // A malformed network fingerprint must never prevent teardown.
    pub fn approved_network(&self) -> Result<&str> {
        match self.network_hash.as_deref() {
            None => Ok("initial"),
            Some(hash) if crate::network::valid_hash(hash) => Ok(hash),
            _ => bail!("invalid saved network fingerprint"),
        }
    }
}

pub struct Store {
    base: PathBuf,
    lock: File,
}

impl Store {
    pub fn open() -> Result<Self> {
        let base = PathBuf::from(std::env::var_os("HOME").context("HOME missing")?)
            .join(".local/state/artex-sbx-cloud");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&base)?;
        let meta = base.symlink_metadata()?;
        ensure!(
            meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
            "cloud state must be a private directory"
        );
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(base.join("lock"))?;

        Ok(Self { base, lock })
    }
    pub fn failed_machines(&self) -> Result<machines::Failed> {
        machines::load(&self.base)
    }
    /// Skip this machine on the next order. Failure is only reported, so it
    /// cannot get in the way of deleting the instance.
    fn remember_failure(&self, job: &Job) {
        let Some(machine) = job.machine else { return };
        match machines::remember(&self.base, machine) {
            Ok(()) => eprintln!(
                "Machine {machine} failed to boot. Orders skip it for 24 hours, so you can run up again."
            ),
            Err(e) => eprintln!("Machine {machine} failed to boot but was not saved: {e:#}"),
        }
    }
    fn path(&self) -> PathBuf {
        self.base.join("active.json")
    }
    fn dir(&self, job: &Job) -> PathBuf {
        self.base.join(&job.label)
    }
    pub fn load(&self) -> Result<Option<Job>> {
        let path = self.path();
        if !path.try_exists()? {
            return Ok(None);
        }
        let job: Job = serde_json::from_slice(&fs::read(path)?)?;
        ensure!(
            job.label
                .strip_prefix("artex-ui-")
                .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            "invalid job label"
        );
        Ok(Some(job))
    }
    fn save(&self, j: &Job) -> Result<()> {
        let mut f = tempfile::NamedTempFile::new_in(&self.base)?;
        f.write_all(&serde_json::to_vec(j)?)?;
        f.as_file().sync_all()?;
        f.persist(self.path())?;
        Ok(())
    }
    fn host(&self, j: &Job) -> Result<Host> {
        Host::new(
            self.dir(j),
            j.ip.context("host IP unknown")?,
            j.port.context("host port unknown")?,
        )
    }
    fn release_key(&self, key: &Secret, j: &mut Job) -> Result<()> {
        if let Some(k) = j.key_id {
            vast(key, "DELETE", &format!("/api/v0/ssh/{k}/"), None)?;
            j.key_id = None;
            self.save(j)?;
        }
        Ok(())
    }
    fn retire(&self, key: &Secret, j: &mut Job) -> Result<()> {
        if let Ok(host) = self.host(j) {
            host.close();
        }
        self.release_key(key, j)?;
        let identity = self.dir(j).join("identity");
        if identity.try_exists()? {
            fs::remove_file(identity)?;
        }
        fs::rename(self.path(), self.dir(j).join("finished.json"))?;
        Ok(())
    }
    pub fn lock(&self) -> Result<()> {
        self.lock
            .try_lock()
            .context("another command is updating the rental")?;
        Ok(())
    }

    pub fn destroy(&self, key: &Secret, j: &mut Job, yes: bool) -> Result<()> {
        let id=j.id.context("order has no confirmed instance ID. Check Vast.ai for the ownership label before proceeding")?;
        if let Some(row) = lookup(key, j)? {
            if !yes {
                confirm(&format!(
                    "Wipe and destroy instance {id}, discarding its private console data?"
                ))?;
            }
            // The last chance to copy it. Never a reason to keep the instance.
            if j.started && provider_ready(&row) {
                self.keep_connections(j);
            }
            // Setup sends nothing private until the deadline is armed.
            if j.armed && provider_ready(&row) {
                self.wipe(j, id);
            }
            let path = format!("/api/v0/instances/{id}/");
            let deleted = vast(key, "DELETE", &path, Some(json!({})));
            for _ in 0..8 {
                if lookup(key, j)?.is_none() {
                    break;
                }
                thread::sleep(Duration::from_secs(3));
            }
            if lookup(key, j)?.is_some() {
                deleted?;
                bail!("instance {id} may still be billing. Deletion unconfirmed");
            }
        }
        self.retire(key, j)?;
        println!("Instance {id} confirmed gone.");
        Ok(())
    }

    /// Failure is only reported: an instance left running keeps billing, and
    /// deleting it is still the best way left to discard the data.
    fn wipe(&self, job: &Job, id: u64) {
        println!("Disk         overwriting the rental's data, 10 minutes at most");
        match self.host(job).and_then(|host| host.wipe(id)) {
            Ok(()) => println!("Disk         wiped"),
            Err(e) => {
                eprintln!("Disk         wipe not finished: {e:#}. Deleting the instance anyway")
            }
        }
    }

    /// Update this Mac's copy of the connection log. Failure is only reported:
    /// the caller has more important work, such as ending the rental.
    fn keep_connections(&self, job: &Job) {
        let saved = self
            .host(job)
            .and_then(|host| host.connections(job))
            .and_then(|lines| connections::save(&self.base, &job.label, lines));
        match saved {
            Ok(_) => self.show_saved(job),
            Err(e) => eprintln!("Connections  not saved: {e:#}"),
        }
    }
    fn show_saved(&self, job: &Job) {
        let path = connections::path(&self.base, &job.label);
        if path.exists() {
            println!("Connections  saved in {}", path.display());
        }
    }

    pub fn connections(&self, count: usize) -> Result<()> {
        let (job, host) = self.running()?;
        let lines = host
            .connections(&job)
            .context("could not read the connection log")?;
        let shown = |lines: &[String]| {
            if lines.is_empty() {
                println!("No connections logged yet.");
            }
            for line in &lines[lines.len().saturating_sub(count)..] {
                println!("{line}");
            }
        };
        match connections::save(&self.base, &job.label, lines.clone()) {
            Ok(all) => shown(&all),
            Err(e) => {
                shown(&lines);
                eprintln!("Connections  not saved: {e:#}");
            }
        }
        Ok(())
    }

    /// The active rental, once its setup has started and while it is running.
    fn running(&self) -> Result<(Job, Host)> {
        self.lock()?;
        let job = self
            .load()?
            .context("no active rental. Run artex-sbx-cloud up first")?;
        ensure!(
            job.armed && job.started,
            "rental setup is incomplete. Check status"
        );
        ensure!(
            now() < job.deadline,
            "rental deadline reached. Check status"
        );
        let row = lookup(&credentials::read(0)?, &job)?.context("instance gone. Check status")?;
        ensure!(
            provider_ready(&row),
            "instance is not running. Check status"
        );
        let host = self.host(&job)?;
        ensure!(
            now() < job.deadline,
            "rental deadline reached. Check status"
        );
        Ok((job, host))
    }

    pub fn network(&self, args: &[String]) -> Result<()> {
        let (mut job, host) = self.running()?;
        if let Some(hash) = host.network(&job, args)? {
            job.network_hash = Some(hash);
            self.save(&job)
                .context("remote policy applied but could not save its fingerprint")?;
            println!("Applied the allow-list to the running guest.");
        }
        Ok(())
    }

    pub fn status(&self, token: bool) -> Result<()> {
        let Some(mut job) = self.load()? else {
            println!("No active rental.");
            return Ok(());
        };
        let key = credentials::read(0)?;
        let Some(row) = lookup(&key, &job)? else {
            self.lock()?;
            ensure!(
                self.load()?.is_some_and(|active| active.label == job.label),
                "rental changed, retry status"
            );
            self.retire(&key, &mut job)?;
            println!("Instance gone.");
            self.show_saved(&job);
            return Ok(());
        };
        if token {
            return self.host(&job)?.token();
        }
        show(&job);
        if job.started {
            let host = self.host(&job)?;
            let report = host.status()?;
            println!("Status       {report}");
            if let Some(port) = job.local_port
                && host.connected(&job)
            {
                println!("Open ARTEX   http://127.0.0.1:{port}/");
                host.login_help();
            }
            if report.starts_with("ready ") {
                self.keep_connections(&job);
            }
        } else {
            let state = row["actual_status"]
                .as_str()
                .unwrap_or("pending")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(24)
                .collect::<String>();
            println!(
                "Provider     {state} · SSH mapped {} · deadline armed {}",
                row["ports"]["22/tcp"][0]["HostPort"] != Value::Null,
                job.armed
            );
            if let (Some(addr), Some(port)) = (
                row["public_ipaddr"].as_str(),
                row["ports"]["22/tcp"][0]["HostPort"].as_str(),
            ) {
                let host = Host::new(self.dir(&job), addr.parse()?, port.parse()?)?;
                host.connection_check()?;
            }
        }
        Ok(())
    }
    fn wait(&self, mut job: Job, names: Option<&CompanyNames>, key: &Secret) -> Result<()> {
        let host = self.host(&job)?;
        // status and destroy remain available while waiting for the host.
        self.lock.unlock()?;
        let mut last = String::new();
        let mut misses = 0;
        loop {
            ensure!(now() < job.deadline, "deadline reached. Check status");
            let report = match host.status() {
                Ok(report) => {
                    misses = 0;
                    report
                }
                Err(e) => {
                    misses += 1;
                    if misses >= 5 {
                        return Err(e.context("lost SSH. Check status or destroy"));
                    }
                    thread::sleep(Duration::from_secs(5));
                    continue;
                }
            };
            if last != report {
                println!("Status       {report}");
                last = report.clone();
            }
            ensure!(
                !report.contains("failed"),
                "host setup failed. The rental remains until its deadline or artex-sbx-cloud destroy"
            );
            if report.starts_with("ready ") {
                break;
            }
            thread::sleep(Duration::from_secs(8));
        }
        self.lock.lock()?;
        job = self
            .load()?
            .filter(|j| j.label == job.label)
            .context("the rental changed during startup")?;
        let port = host.link(&job)?;
        job.local_port = Some(port);
        self.save(&job)?;
        println!("\nOpen ARTEX   http://127.0.0.1:{port}/");
        println!("UI verification only. Task execution is disabled.");
        if let Some(names) = names {
            ensure!(
                now() < job.deadline && lookup(key, &job)?.is_some(),
                "rental expired or changed"
            );
            host.preview_names(names).context("company view unconfirmed. Existing data is never replaced. The rental may still be billing, check status")?;
            println!(
                "Company view  {} display names. The full archive stays on your Mac.",
                names.len()
            );
        }
        host.login_help();
        self.keep_connections(&job);
        show(&job);
        println!("End rental   artex-sbx-cloud destroy");
        Ok(())
    }

    pub fn up(
        &self,
        cfg: &Config,
        yes: bool,
        cap: Option<f64>,
        cutoff: Option<u64>,
        names: Option<&CompanyNames>,
    ) -> Result<()> {
        self.lock()?;
        if let Some(names) = names {
            ensure!(
                !yes && io::stdout().is_terminal(),
                "company preview requires an interactive terminal"
            );
            println!(
                "The rental operator can read and retain the names. Only proceed if you can share them."
            );
            confirm(&format!(
                "Send {} company display names to this Vast.ai preview?",
                names.len()
            ))?;
        }
        let key = credentials::read(0)?;
        if let Some(mut j) = self.load()? {
            show(&j);
            if lookup(&key, &j)?.is_none() {
                self.retire(&key, &mut j)?;
                bail!("previous instance is gone. Run up again to request a new one")
            }
            if !j.started {
                println!("Resuming the saved order with its original deadline.");
                if j.armed && self.host(&j)?.status().is_ok() {
                    j.started = true;
                    self.save(&j)?;
                } else {
                    if let Err(e) = self.provision(
                        &mut j,
                        cfg,
                        &key,
                        &credentials::read(1)?,
                        &credentials::read(2)?,
                    ) {
                        if !j.armed {
                            self.destroy(&key, &mut j, true)?;
                        }
                        return Err(e);
                    }
                }
            }
            return self.wait(j, names, &key);
        }
        let deadline = expiration(now(), cfg.timeouts.instance_deadline.secs(), cutoff);
        let max_seconds = deadline.saturating_sub(now());
        ensure!(max_seconds >= 300, "deadline too short for verification");
        ensure!(!yes || cap.is_some(), "unattended up requires --max-spend");
        ensure!(
            cap.is_none_or(|v| v > 0.0 && v.is_finite()),
            "invalid spend limit"
        );
        let id = credentials::read(1)?;
        let secret = credentials::read(2)?;
        cloud::objects(cfg, &id, &secret)?;
        let credit = vast(&key, "GET", "/api/v0/users/current/", None)?;
        let available =
            number(&credit["credit"]).context("provider did not report available credit")?;
        let mut offers = cloud::offers(&key, &cfg.provider)?;
        let skipped = machines::skip(&mut offers, &self.failed_machines()?);
        if skipped > 0 {
            println!("Skipped      {skipped} offers on machines that recently failed to boot");
        }
        let selected = offers.first().with_context(|| {
            if skipped > 0 {
                format!(
                    "no other eligible Vast VM. To retry the skipped machines, delete {}",
                    machines::path(&self.base).display()
                )
            } else {
                "no eligible Vast VM".into()
            }
        })?;
        let rate = selected["dph_total"].as_f64().context("invalid quote")?;
        let cost = rate * max_seconds as f64 / 3600.;
        ensure!(
            cap.is_none_or(|c| cost <= c) && cost <= available,
            "quote exceeds the budget or available credit"
        );
        let offer = selected["id"].as_u64().context("missing offer id")?;
        let machine = selected["machine_id"].as_u64();
        println!(
            "GPU          {}{}",
            cloud::gpu(selected),
            machine.map_or(String::new(), |id| format!(" · machine {id}"))
        );
        println!(
            "One UI-only instance at ${rate:.2}/h for up to {} minutes. Compute up to ${cost:.2}, transfer extra.",
            max_seconds / 60
        );
        println!("The preview stops up to 10 minutes before the deadline to wipe the disk.");
        if !yes {
            confirm("Rent this GPU?")?;
        }
        ensure!(
            deadline.saturating_sub(now()) >= 300,
            "approval window expired"
        );
        let mut random = [0u8; 8];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        let mut j = Job {
            label: format!("artex-ui-{}", hex::encode(random)),
            deadline,
            id: None,
            rate,
            key_id: None,
            machine,
            ip: None,
            port: None,
            local_port: None,
            network_hash: None,
            armed: false,
            started: false,
        };
        let dir = self.dir(&j);
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let public = remote::keypair(&dir, &j.label)?;
        let registered = vast(
            &key,
            "POST",
            "/api/v0/ssh/",
            Some(json!({"ssh_key":public})),
        )?;
        j.key_id = Some(
            registered["key"]["id"]
                .as_u64()
                .or_else(|| registered["id"].as_u64())
                .context("key registration not confirmed")?,
        );
        self.save(&j)?;
        println!("Order        {}", j.label);
        let reply = vast(
            &key,
            "PUT",
            &format!("/api/v0/asks/{offer}/"),
            Some(json!({
                "client_id":"me","image":cfg.provider.image,"env":{},"price":null,
                "disk":cfg.provider.disk_gb,"label":j.label,"extra":null,"onstart":null,
                "image_login":null,"python_utf8":false,"lang_utf8":false,"use_jupyter_lab":false,
                "jupyter_dir":null,"force":false,"cancel_unavail":false,"template_hash_id":null,
                "user":null,"runtype":"ssh_direc ssh_proxy"
            })),
        );
        j.id = reply
            .as_ref()
            .ok()
            .and_then(|v| v["new_contract"].as_u64())
            .filter(|n| *n > 0);
        if j.id.is_none() {
            let _ = self.release_key(&key, &mut j);
            reply.context(
                "order not confirmed. Check Vast.ai using the saved label before retrying",
            )?;
            bail!("provider returned no contract id. Check the saved label on Vast.ai");
        }
        self.save(&j)?;
        show(&j);
        if let Err(err) = self.provision(&mut j, cfg, &key, &id, &secret) {
            eprintln!("Initial setup failed. Checking teardown for this rental.");
            self.destroy(&key, &mut j, true)?;
            return Err(err);
        }
        self.wait(j, names, &key)
    }

    fn provision(
        &self,
        job: &mut Job,
        cfg: &Config,
        key: &Secret,
        id: &Secret,
        secret: &Secret,
    ) -> Result<()> {
        let until = (now() + 240).min(job.deadline.saturating_sub(120));
        let mut exits = 0;
        let host = loop {
            if now() >= until {
                self.remember_failure(job);
                bail!("SSH did not become ready");
            }
            if let Some(row) = lookup(key, job)? {
                // Look twice, in case the provider is still updating the status.
                exits = if exited(&row) { exits + 1 } else { 0 };
                if exits >= 2 {
                    self.remember_failure(job);
                    bail!("the VM exited before it finished booting");
                }
                // A Vast KVM host can answer on its mapped port before the VM
                // finishes generating its own host key. Never pin that early key.
                if !provider_ready(&row) {
                    thread::sleep(Duration::from_secs(6));
                    continue;
                }
                let ssh = &row["ports"]["22/tcp"][0]["HostPort"];
                if let (Some(addr), Some(port)) = (
                    row["public_ipaddr"].as_str(),
                    ssh.as_str()
                        .and_then(|s| s.parse::<u16>().ok())
                        .or_else(|| ssh.as_u64().and_then(|v| u16::try_from(v).ok())),
                ) {
                    job.ip = Some(addr.parse()?);
                    job.port = Some(port);
                    let host = self.host(job)?;
                    if host.pin(job.id.context("no instance id")?).is_ok() {
                        break host;
                    }
                }
            }
            thread::sleep(Duration::from_secs(6));
        };
        self.save(job)?;
        host.arm(job)
            .context("cannot arm and verify the instance deadline")?;
        job.armed = true;
        self.save(job)?;
        println!("Automatic deletion timer verified.");
        if self.release_key(key, job).is_err() {
            eprintln!("Provider key cleanup pending until teardown.");
        }
        let link = |a: &crate::config::Artifact| -> Result<Value> {
            Ok(json!({"url":cloud::url(cfg,a,id,secret,"GET")?,"sha":a.sha256}))
        };
        let m = &cfg.model_server;
        let inputs = json!({"label":job.label,"model":cfg.model,"parallel":m.parallel.unwrap_or(1),
            "context":m.context.unwrap_or(262144),"kv":m.kv.as_deref().unwrap_or("q8_0"),"drafting":m.drafting.as_deref().unwrap_or("mtp"),
            "weights":link(&cfg.artifacts.model)?,"gateway":link(&cfg.artifacts.litellm_image)?,"engine":link(&cfg.artifacts.engine_image)?});
        host.setup(&serde_json::to_vec(&inputs)?)?;
        job.started = true;
        self.save(job)?;
        Ok(())
    }
}

fn provider_ready(row: &Value) -> bool {
    row["actual_status"] == "running" && row["intended_status"] != "stopped"
}

/// The provider gave up on the VM. It never starts again by itself.
fn exited(row: &Value) -> bool {
    row["actual_status"] == "exited"
}

fn expiration(start: u64, configured: u64, cutoff: Option<u64>) -> u64 {
    (start + configured.min(MAX_DEADLINE_SECS)).min(cutoff.unwrap_or(u64::MAX))
}
fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}
fn confirm(text: &str) -> Result<()> {
    ensure!(
        io::stdin().is_terminal(),
        "interactive confirmation required"
    );
    print!("{text} [y/N] ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    ensure!(
        matches!(line.trim().to_lowercase().as_str(), "y" | "yes"),
        "cancelled"
    );
    Ok(())
}
fn show(j: &Job) {
    let at = credentials::command("/bin/date")
        .args(["-r", &j.deadline.to_string(), "+%Y-%m-%d %H:%M:%S %Z"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_else(|| j.deadline.to_string());
    println!(
        "Instance     {} · ${:.2}/h · deadline {at}",
        j.id.map(|n| n.to_string())
            .unwrap_or_else(|| j.label.clone()),
        j.rate
    );
}
fn lookup(key: &Secret, j: &Job) -> Result<Option<Value>> {
    let id =
        j.id.with_context(|| format!("order unconfirmed. Check label {} on Vast.ai", j.label))?;
    let data = vast(
        key,
        "GET",
        &format!("/api/v0/instances/{id}/?owner=me"),
        None,
    )?;
    verify_instance(data, id, &j.label)
}

fn verify_instance(data: Value, id: u64, label: &str) -> Result<Option<Value>> {
    let row = match data.get("instances") {
        Some(Value::Null) => return Ok(None),
        Some(Value::Array(rows)) if rows.is_empty() => return Ok(None),
        Some(Value::Array(rows)) => rows
            .iter()
            .find(|row| row["id"] == id)
            .context("wrong instance")?,
        Some(value) => value,
        _ => bail!("ambiguous instance status"),
    };
    ensure!(
        row["id"] == id && row["label"] == label,
        "provider ownership mismatch. Refusing to act"
    );
    Ok(Some(row.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_pin_the_boot_host_key() {
        assert!(!provider_ready(
            &json!({"actual_status":"created","cur_state":"running"})
        ));
        assert!(!provider_ready(
            &json!({"actual_status":"running","intended_status":"stopped"})
        ));
        assert!(provider_ready(
            &json!({"actual_status":"running","intended_status":"running"})
        ));
    }
    #[test]
    fn only_an_exited_vm_ends_the_wait_early() {
        assert!(exited(&json!({"actual_status":"exited"})));
        for status in [
            json!("created"),
            json!("loading"),
            json!("running"),
            json!(null),
        ] {
            assert!(!exited(&json!({"actual_status":status})));
        }
    }
    #[test]
    fn jobs_from_older_clients_still_load() {
        let old = json!({"label":"a","id":1,"key_id":null,"deadline":1,"rate":1.0,"ip":null,
            "port":null,"local_port":null,"armed":false,"started":false});
        let job: Job = serde_json::from_value(old).unwrap();
        assert_eq!(job.machine, None);
    }
    #[test]
    fn mismatched_ownership_or_incomplete_replies_fail_closed() {
        let reply = json!({"instances":{"id":1,"label":"a"}});
        assert!(verify_instance(reply.clone(), 1, "a").unwrap().is_some());
        assert!(verify_instance(reply.clone(), 1, "b").is_err());
        assert!(verify_instance(reply, 2, "a").is_err());
        assert!(verify_instance(json!({}), 1, "a").is_err());
        assert!(
            verify_instance(json!({"instances":[]}), 1, "a")
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn original_cutoff_is_never_extended() {
        assert_eq!(expiration(500, 7200, None), 7700);
        assert_eq!(expiration(700, 32400, Some(7700)), 7700);
        assert_eq!(expiration(700, 300, Some(7700)), 1000);
    }
    #[test]
    fn rentals_run_as_configured_up_to_48_hours() {
        assert_eq!(expiration(500, 32400, None), 32900);
        assert_eq!(expiration(0, MAX_DEADLINE_SECS, None), 172800);
        assert_eq!(expiration(0, MAX_DEADLINE_SECS + 3600, None), 172800);
    }
}
