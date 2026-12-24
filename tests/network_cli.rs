use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn unavailable_rentals_fail_before_provider_or_ssh_access() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join(".local/state/artex-sbx-cloud");
    let run = |message: &str| {
        for args in [&["al", "list"][..], &["logs", "--connections"]] {
            let output = Command::new(env!("CARGO_BIN_EXE_artex-sbx-cloud"))
                .env_clear()
                .env("HOME", home.path())
                .args(args)
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(
                !output.status.success() && error.contains(message),
                "{error}"
            );
        }
    };
    run("no active rental");
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let mut job = serde_json::json!({
        "label": "artex-ui-1234567890abcdef", "deadline": 1,
        "rate": 1, "armed": true, "started": false,
    });
    let path = state.join("active.json");
    fs::write(&path, job.to_string()).unwrap();
    run("setup is incomplete");
    job["started"] = true.into();
    fs::write(&path, job.to_string()).unwrap();
    run("deadline reached");
    assert_eq!(fs::read_to_string(path).unwrap(), job.to_string());
}
