//! Pinned SSH to one VM. Use only job keys. The only local listener is the web UI.
use crate::{connections, credentials::command, rental::Job};
use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{IsTerminal, Write},
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

const REMOTE: &str = "/root/artex-cloud";
const NETWORK: &str = include_str!("../host/network.sh");
const WIPE: &str = include_str!("../host/wipe.sh");
/// Overwriting a disk takes minutes. A slow or stuck host cannot keep billing.
const WIPE_LIMIT: Duration = Duration::from_secs(600);
const SCRIPTS: &[(&str, &str)] = &[
    ("network.sh", NETWORK),
    ("wipe.sh", WIPE),
    ("bootstrap", include_str!("../host/bootstrap")),
    ("panel-build", include_str!("../host/panel-build")),
    ("sandbox.sh", include_str!("../host/sandbox.sh")),
    ("gateway.sh", include_str!("../host/gateway.sh")),
    ("model-server", include_str!("../host/model-server")),
    ("model-test", include_str!("../host/model-test")),
];

pub fn keypair(dir: &Path, label: &str) -> Result<String> {
    let out = command("/usr/bin/ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", label, "-f"])
        .arg(dir.join("identity"))
        .stdin(Stdio::null())
        .output()?;
    ensure!(
        out.status.success(),
        "could not generate an instance SSH key"
    );
    Ok(std::fs::read_to_string(dir.join("identity.pub"))?
        .trim()
        .to_owned())
}

pub struct Host {
    dir: PathBuf,
    ip: Ipv4Addr,
    port: u16,
}

impl Host {
    pub fn new(dir: PathBuf, ip: Ipv4Addr, port: u16) -> Result<Self> {
        ensure!(
            port != 0
                && !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && !ip.is_link_local()
                && !ip.is_private(),
            "invalid provider SSH address"
        );
        Ok(Self { dir, ip, port })
    }

    fn base(&self, first: bool) -> Command {
        let mut ssh = command("/usr/bin/ssh");
        ssh.args(["-F", "/dev/null", "-T", "-p", &self.port.to_string(), "-i"])
            .arg(self.dir.join("identity"));
        for option in [
            "IdentityAgent=none",
            "IdentitiesOnly=yes",
            "ForwardAgent=no",
            "ForwardX11=no",
            "BatchMode=yes",
            "LogLevel=ERROR",
            "ConnectTimeout=8",
            "ServerAliveInterval=10",
            "ServerAliveCountMax=3",
            "GlobalKnownHostsFile=/dev/null",
            "UpdateHostKeys=no",
        ] {
            ssh.args(["-o", option]);
        }
        ssh.args([
            "-o",
            &format!(
                "UserKnownHostsFile={}",
                self.dir.join("known_hosts").display()
            ),
            "-o",
            if first {
                "StrictHostKeyChecking=accept-new"
            } else {
                "StrictHostKeyChecking=yes"
            },
        ]);
        ssh
    }

    fn login(&self) -> String {
        format!("root@{}", self.ip)
    }

    pub fn call(&self, cmd: &str, input: &[u8]) -> Result<String> {
        self.run(cmd, input, false)
    }

    fn run(&self, cmd: &str, input: &[u8], first: bool) -> Result<String> {
        let out = self.execute(cmd, input, first)?;
        ensure!(
            out.status.success(),
            "remote command failed ({})",
            out.status
        );
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// One command on a connection of its own, apart from the UI tunnel.
    fn single(&self, cmd: &str, first: bool) -> Command {
        let mut ssh = self.base(first);
        ssh.args([
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPath=none",
        ])
        .arg(self.login())
        .arg(cmd);
        ssh
    }

    fn execute(&self, cmd: &str, input: &[u8], first: bool) -> Result<std::process::Output> {
        let mut child = self
            .single(cmd, first)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let written = child.stdin.take().unwrap().write_all(input);
        let out = child.wait_with_output()?;
        written?;
        Ok(out)
    }

    pub fn network(&self, job: &Job, args: &[String]) -> Result<Option<String>> {
        // Stream the same helpers used at boot so an already running preview
        // can use the current client. Keep request data off the SSH command line.
        let script = network_script(job, args)?;
        let out = self.execute("bash -se", script.as_bytes(), false)?;
        // Only this command returns diagnostics on stdout, including failed
        // guest tests. Never forward general bootstrap or SSH stderr.
        let text = String::from_utf8_lossy(&out.stdout);
        let edit = matches!(args[0].as_str(), "add" | "rm" | "budget" | "apply");
        let (message, hash) = network_response(&text, edit && out.status.success())?;
        let message = message.replace(|c: char| c.is_control() && !matches!(c, '\n' | '\t'), "?");
        if !out.status.success() {
            eprint!("{message}");
            bail!(
                "network-allow-list failed ({}). Check status and the live rules with al show",
                out.status
            );
        }
        print!("{message}");
        Ok(hash)
    }

    /// Every connection the host still has a record of, within a time limit.
    pub fn connections(&self, job: &Job) -> Result<Vec<String>> {
        let script = network_script(job, &["connections".into(), connections::MAX_LINES.into()])?;
        let (status, out) = connections::bounded(
            self.single("bash -se", false),
            script.into_bytes(),
            connections::TIME_LIMIT,
            connections::MAX_BYTES,
        )?;
        let text = String::from_utf8_lossy(&out);
        if !status.success() {
            let reason = text
                .lines()
                .last()
                .unwrap_or("no reply from the host")
                .replace(char::is_control, "?");
            bail!("{reason}");
        }
        Ok(connections::parse(&text))
    }

    /// Overwrite this rental's data before the provider deletes the instance.
    pub fn wipe(&self, id: u64) -> Result<()> {
        let script = format!("{WIPE}\nwipe_host {id} </dev/null 2>&1\n");
        let (status, out) = connections::bounded(
            self.single("bash -se", false),
            script.into_bytes(),
            WIPE_LIMIT,
            1 << 16,
        )?;
        wipe_result(status.success(), &String::from_utf8_lossy(&out))
    }

    pub fn connection_check(&self) -> Result<()> {
        let out = self
            .base(false)
            .args(["-o", "ClearAllForwardings=yes"])
            .arg(self.login())
            .arg("true")
            .stdin(Stdio::null())
            .output()?;
        if out.status.success() {
            println!("SSH connected");
        } else {
            let msg = String::from_utf8_lossy(&out.stderr);
            let reason = [
                "Connection refused",
                "Operation timed out",
                "Connection timed out",
                "Permission denied",
                "Host key verification failed",
                "Connection closed",
                "Connection reset",
                "not known",
                "No route to host",
            ]
            .into_iter()
            .find(|s| msg.contains(s))
            .unwrap_or("unavailable");
            println!("SSH          {reason}");
        }
        Ok(())
    }
    pub fn pin(&self, id: u64) -> Result<()> {
        let check = format!(
            r#"test -c /dev/kvm && tr -d '"' < /etc/environment | grep -Eq '^CONTAINER_ID=(C[.])?{id}$'"#
        );
        self.run(&check, &[], true)?;
        thread::sleep(Duration::from_secs(2));
        self.call(&check, &[])?;
        Ok(())
    }

    pub fn arm(&self, job: &Job) -> Result<()> {
        let cmd = format!(
            "set -eu; umask 077; mkdir -p {REMOTE}; cd {REMOTE}; cat > deadline; chmod 700 deadline; grep -q '^CONTAINER_API_KEY=.' /etc/environment; grep -q '^CONTAINER_ID=.' /etc/environment; ./deadline arm {} vast; ./deadline status",
            job.deadline
        );
        let result = self.call(&cmd, include_bytes!("../host/deadline"))?;
        ensure!(
            result.contains(&format!(
                "deadline={} provider=vast timer=active wipe_timer=active",
                job.deadline
            )),
            "host did not verify the deletion and wipe timers"
        );
        Ok(())
    }

    pub fn setup(&self, inputs: &[u8]) -> Result<()> {
        let mut bundle = format!("set -eu\ncd {REMOTE}\numask 077\n");
        for (name, body) in SCRIPTS {
            bundle.push_str(&format!(
                "cat > {name} <<'___END_HOST_FILE___'\n{body}\n___END_HOST_FILE___\n"
            ));
        }
        self.call("bash -se", bundle.as_bytes())
            .context("copy host scripts")?;
        self.call(&format!("set -eu; cd {REMOTE}; umask 077; cat >inputs; echo starting >stage; systemd-run --quiet --remain-after-exit --unit=artex-cloud-check --property=WorkingDirectory={REMOTE} --property=UMask=0077 /bin/bash -c 'exec /bin/bash ./bootstrap start >bootstrap.log 2>&1'"),inputs).context("start the console host")?;
        Ok(())
    }

    pub fn status(&self) -> Result<String> {
        let status = self.call("cd /root/artex-cloud && bash bootstrap status", &[])?;
        ensure!(
            !status.is_empty()
                && status.len() <= 150
                && status
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'-' || b == b' '),
            "unexpected host status"
        );
        Ok(status)
    }

    pub fn preview_names(&self, names: &crate::company_view::CompanyNames) -> Result<()> {
        // Run only after link() checked the isolated guest and the forwarded UI.
        // Pass values solely over stdin to the existing restricted guest.
        let cmd = r#"set -eu
cd /root/artex-cloud
export ARTEX_SBX_STATE=/var/lib/artex-preview
source ./sandbox.sh
guest_run 'cd "$APP" && din compose exec -T postgres psql -X -qAt -U artex -d artex -v ON_ERROR_STOP=1'"#;
        let count = self.call(cmd, &names.payload())?;
        ensure!(
            count == names.len().to_string(),
            "company view verification failed"
        );
        Ok(())
    }

    pub fn token(&self) -> Result<()> {
        ensure!(
            std::io::stdout().is_terminal(),
            "setup token is only shown in an interactive terminal"
        );
        let token = self.call("cd /root/artex-cloud && bash bootstrap token", &[])?;
        ensure!(
            token.len() <= 256
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "unrecognized token output"
        );
        println!("{}", first_login(&token));
        Ok(())
    }

    /// First-login help beside the link. The token itself never reaches a pipe
    /// or log, and a failed lookup must not hide the rest of the report.
    pub fn login_help(&self) {
        if !std::io::stdout().is_terminal() {
            println!(
                "First login  if no password is set, run artex-sbx-cloud token in your terminal"
            );
        } else if self.token().is_err() {
            println!("Setup token  could not be read. Try artex-sbx-cloud token");
        }
    }

    fn control(&self, verb: &str) -> bool {
        self.base(false)
            .arg("-S")
            .arg(self.dir.join("ui.sock"))
            .args(["-O", verb])
            .arg(self.login())
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|o| o.status.success())
    }
    pub fn connected(&self, job: &Job) -> bool {
        self.control("check") && job.local_port.is_some_and(|p| healthy(p, &job.label))
    }
    pub fn close(&self) {
        let _ = self.control("exit");
    }

    pub fn link(&self, job: &Job) -> Result<u16> {
        let remote: u16 = self
            .call(
                "bash -se",
                format!(
                    "{NETWORK}\nnetwork_init\npreview_link '{}' </dev/null\n",
                    job.approved_network()?
                )
                .as_bytes(),
            )?
            .parse()?;
        ensure!(
            (8787..=8801).contains(&remote) && remote % 2 == 1,
            "unexpected host port"
        );
        if self.control("check") {
            if let Some(local) = job.local_port
                && healthy(local, &job.label)
            {
                return Ok(local);
            }
            self.close();
        }
        let sock = self.dir.join("ui.sock");
        ensure!(sock.as_os_str().len() < 103, "SSH socket path too long");
        for local in (8787..=8801).step_by(2) {
            let Ok(check) = TcpListener::bind(("127.0.0.1", local)) else {
                continue;
            };
            drop(check);
            let status = self
                .base(false)
                .args(["-M", "-S"])
                .arg(&sock)
                .args([
                    "-o",
                    "ExitOnForwardFailure=yes",
                    "-o",
                    "ControlPersist=no",
                    "-f",
                    "-N",
                    "-L",
                    &format!("127.0.0.1:{local}:127.0.0.1:{remote}"),
                ])
                .arg(self.login())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?;
            if !status.success() {
                continue;
            }
            for _ in 0..3 {
                if self.control("check") && healthy(local, &job.label) {
                    return Ok(local);
                }
                thread::sleep(Duration::from_secs(1));
            }
            self.close();
            bail!("the local link did not reach this rental's healthy UI");
        }
        bail!("no available local console port")
    }
}

fn wipe_result(success: bool, text: &str) -> Result<()> {
    let last = text.lines().last().unwrap_or("no reply from the host");
    ensure!(
        success && matches!(last, "wiped" | "empty"),
        "{}",
        last.replace(char::is_control, "?")
    );
    Ok(())
}

fn network_response(text: &str, edit: bool) -> Result<(&str, Option<String>)> {
    if !edit {
        return Ok((text, None));
    }
    let (message, hash) = text
        .trim_end()
        .rsplit_once("policy-sha256=")
        .context("missing network fingerprint after remote update")?;
    ensure!(
        crate::network::valid_hash(hash),
        "invalid remote network fingerprint"
    );
    Ok((message, Some(hash.to_owned())))
}

fn network_script(job: &Job, args: &[String]) -> Result<String> {
    // Single-quote each argument as one literal bash word, including empty notes.
    let mut script = format!(
        "{NETWORK}\nnetwork_init\nnetwork_request '{}' {} '{}'",
        job.label,
        job.deadline,
        job.approved_network()?
    );
    for arg in args {
        script.push_str(" '");
        script.push_str(&arg.replace('\'', "'\\''"));
        script.push('\'');
    }
    script.push_str(" </dev/null 2>&1\n");
    Ok(script)
}

fn healthy(port: u16, label: &str) -> bool {
    ["/api/ready", "/"].iter().all(|path| {
        let Ok(out) = command("/usr/bin/curl")
            .args([
                "-q",
                "--noproxy",
                "*",
                "-s",
                "--max-time",
                "6",
                "--max-filesize",
                "2097152",
                "-i",
                &format!("http://127.0.0.1:{port}{path}"),
            ])
            .output()
        else {
            return false;
        };
        if !out.status.success() {
            return false;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        check_response(&text, path, label)
    })
}

fn check_response(text: &str, path: &str, label: &str) -> bool {
    let Some((headers, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    headers
        .lines()
        .next()
        .is_some_and(|h| h.starts_with("HTTP/1.1 200 "))
        && headers
            .lines()
            .any(|s| s.eq_ignore_ascii_case(&format!("X-Artex-Cloud: {label}")))
        && if path == "/" {
            headers.to_lowercase().contains("content-type: text/html")
        } else {
            serde_json::from_str::<serde_json::Value>(body).is_ok_and(|v| v["ready"] == true)
        }
}

fn first_login(token: &str) -> String {
    if token.is_empty() {
        return "Setup token  none. A password is already set, or ARTEX is not up".into();
    }
    format!(
        "First login  the setup page asks for this token, then a new password (at least 12 characters)\nSetup token  {token}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_login_always_says_something() {
        let shown = first_login("abc-123");
        assert!(shown.contains("setup page") && shown.ends_with("Setup token  abc-123"));
        assert!(first_login("").contains("password is already set"));
    }

    #[test]
    fn network_request_passes_literal_arguments() {
        let job = serde_json::from_value(serde_json::json!({
            "label":"artex-ui-1234567890123456", "deadline": 100, "rate":1.0,
            "armed":true, "started":true,
        }))
        .unwrap();
        let note = r#"it's my "$HOME" $(echo wrong); \*"#;
        let script =
            network_script(&job, &["add".into(), "example.org:443".into(), note.into()]).unwrap();
        let command = script.strip_prefix(NETWORK).unwrap();
        let script = format!(
            r#"network_init() {{ :; }}
network_request() {{ printf '%s\n' "$@"; }}
{command}"#
        );
        let result = Command::new("bash")
            .args(["-ec", &script])
            .output()
            .unwrap();
        assert!(result.status.success());
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            format!(
                "{}\n100\ninitial\nadd\nexample.org:443\n{note}\n",
                job.label
            )
        );
    }

    #[test]
    fn only_edits_can_return_a_network_fingerprint() {
        let hash = "ab".repeat(32);
        let result = format!("notice\npolicy-sha256={hash}\n");
        assert_eq!(
            network_response(&result, true).unwrap(),
            ("notice\n", Some(hash))
        );
        assert_eq!(
            network_response(&result, false).unwrap(),
            (result.as_str(), None)
        );
        assert!(network_response("policy-sha256=bogus", true).is_err());
        assert!(network_response("", true).is_err());
    }

    #[test]
    fn only_a_finished_wipe_counts() {
        assert!(wipe_result(true, "wiped\n").is_ok());
        assert!(wipe_result(true, "empty\n").is_ok());
        assert!(wipe_result(true, "").is_err());
        assert!(wipe_result(false, "wiped\n").is_err());
        let error = wipe_result(false, "could not clear swap\x1b\n").unwrap_err();
        assert_eq!(error.to_string(), "could not clear swap?");
    }

    #[test]
    fn web_and_database_checks_require_this_rental() {
        let h = "HTTP/1.1 200 OK\r\nX-Artex-Cloud: artex-ui-123\r\nContent-Type: text/html\r\n\r\n<html>";
        assert!(check_response(h, "/", "artex-ui-123"));
        assert!(!check_response(h, "/", "artex-ui-456"));
        assert!(!check_response(h, "/api/ready", "artex-ui-123"));
        let ready = h
            .replace("text/html", "application/json")
            .replace("<html>", r#"{"ready":true}"#);
        assert!(check_response(&ready, "/api/ready", "artex-ui-123"));
        assert!(!check_response(
            &ready.replace("true", "false"),
            "/api/ready",
            "artex-ui-123"
        ));
        assert!(!check_response(
            &ready.replace("200", "502"),
            "/api/ready",
            "artex-ui-123"
        ));
    }
    #[test]
    fn uses_the_assigned_ssh_user_and_job_specific_key() {
        let host = Host::new("private".into(), "192.0.2.1".parse().unwrap(), 49901).unwrap();
        assert_eq!(host.login(), "root@192.0.2.1");
        let command = host.base(false);
        let args: Vec<_> = command.get_args().collect();
        for option in [
            "-F",
            "/dev/null",
            "49901",
            "private/identity",
            "UserKnownHostsFile=private/known_hosts",
            "StrictHostKeyChecking=yes",
            "ForwardAgent=no",
            "IdentityAgent=none",
        ] {
            assert!(args.contains(&std::ffi::OsStr::new(option)));
        }
    }

    #[test]
    fn invalid_destinations_are_refused() {
        for ip in ["127.0.0.1", "10.0.0.2", "169.254.169.254", "0.0.0.0"] {
            assert!(Host::new("private".into(), ip.parse().unwrap(), 22).is_err());
        }
    }

    #[test]
    fn verification_bundle_keeps_tasks_disabled() {
        let panel = include_str!("../host/panel-build");
        assert!(panel.contains("ARTEX_SANDBOX: required"));
        assert!(panel.contains("http.StatusForbidden"));
        assert!(!panel.contains("docker.sock"));
        assert!(!panel.contains("artex-runner:"));
        assert!(panel.contains("X-Artex-Cloud"));
        assert!(
            SCRIPTS
                .iter()
                .all(|(_, s)| !s.contains("___END_HOST_FILE___"))
        );
    }
}
