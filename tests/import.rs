use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output};

fn example() -> String {
    let mut text = r#"
model = "demo-model"
results_dir = "/private/projects"
api_key = "PRIVATE-SENTINEL"
[provider]
max_dph = 2.3
min_gpu_ram_gb = 45
token = "PRIVATE-SENTINEL"
[r2]
account_id = "abcdefabcdefabcdefabcdefabcdefab"
bucket = "example-bucket"
secret = "PRIVATE-SENTINEL"
[timeouts]
upload = "4h"
instance_deadline = "9h"
signed_url = "1h"
[model_server]
context = 262144
[targets]
allow = ["/private/projects"]
[artifacts.extra_image]
name = "do-not-copy"
[artifacts.guest_image]
name = "do-not-copy"
"#
    .to_string();
    for key in ["engine_image", "litellm_image", "model"] {
        text += &format!(
            r#"
[artifacts.{key}]
name = "{key}.bin"
key = "images/{key}.bin"
sha256 = "{}"
size = 500
extra = "PRIVATE-SENTINEL"
"#,
            "ab".repeat(32)
        );
    }
    text
}

const CREDENTIALS: [&str; 3] = [
    "ARTEX_SBX_CLOUD_PROVIDER_API_KEY",
    "ARTEX_SBX_CLOUD_R2_ACCESS_KEY_ID",
    "ARTEX_SBX_CLOUD_R2_SECRET_ACCESS_KEY",
];

fn run(home: &Path, args: &[&str]) -> Output {
    let result = Command::new(env!("CARGO_BIN_EXE_artex-sbx-cloud"))
        .args(args)
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .envs(CREDENTIALS.map(|name| (name, "PRIVATE-SENTINEL")))
        .output()
        .unwrap();
    for stream in [&result.stdout, &result.stderr] {
        let text = String::from_utf8_lossy(stream);
        assert!(!text.contains("PRIVATE-SENTINEL"));
        assert!(!text.contains("abcdefabcdef"));
    }
    result
}

const IMPORT: &[&str] = &["init", "--from", "source.toml"];
const DEST: &str = ".config/artex-sbx-cloud/config.toml";

#[test]
fn starter_requires_real_settings_and_preserves_edits() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let dest = home.join(DEST);
    assert!(run(home, &["init"]).status.success());
    assert!(run(home, &["init"]).status.success());
    assert!(!run(home, &["up", "--dry-run"]).status.success());
    let mut cfg: toml::Table = fs::read_to_string(&dest).unwrap().parse().unwrap();
    cfg["model"] = "demo-model".into();
    cfg["r2"]["account_id"] = "ab".repeat(16).into();
    cfg["r2"]["bucket"] = "example-bucket".into();
    for key in ["engine_image", "litellm_image", "model"] {
        let artifact = &mut cfg["artifacts"][key];
        artifact["key"] = format!("objects/{key}").into();
        artifact["sha256"] = "ab".repeat(32).into();
        artifact["size"] = 500.into();
    }
    let edited = toml::to_string(&cfg).unwrap();
    fs::write(&dest, &edited).unwrap();
    assert!(run(home, &["up", "--dry-run"]).status.success());
    assert!(!run(home, &["init"]).status.success());
    assert_eq!(fs::read_to_string(dest).unwrap(), edited);
}

#[test]
fn explicit_source_and_config_override_are_independent() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let source = home.join("my settings.toml");
    let dest = home.join("custom.toml");
    fs::write(&source, example()).unwrap();
    let mut client = Command::new(env!("CARGO_BIN_EXE_artex-sbx-cloud"));
    client
        .env_clear()
        .env("HOME", home)
        .env("ARTEX_SBX_CLOUD_CONFIG", &dest);
    let out = client
        .args(["init", "--from"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(dest.is_file());
    assert!(!home.join(DEST).exists());
    assert_eq!(fs::read_to_string(source).unwrap(), example());
}

#[test]
fn only_public_settings_are_copied_even_from_nested_tables() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let source = home.join("source.toml");
    let dest = home.join(DEST);
    fs::write(&source, example()).unwrap();
    let out = run(home, IMPORT);
    assert!(out.status.success(), "{out:?}");
    assert!(run(home, IMPORT).status.success());
    assert_eq!(fs::read_to_string(source).unwrap(), example());
    assert_eq!(
        fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(dest.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let cfg = fs::read_to_string(dest).unwrap();
    for forbidden in [
        "PRIVATE-SENTINEL",
        "extra_image",
        "guest_image",
        "do-not-copy",
        "/private/projects",
        "targets",
        "upload =",
    ] {
        assert!(!cfg.contains(forbidden));
    }
    assert!(cfg.contains("images/model.bin"));
    let out = run(home, &["doctor"]);
    assert!(out.status.success(), "{out:?}");
    let report = String::from_utf8(out.stdout).unwrap();
    for name in CREDENTIALS {
        assert!(report.contains(name));
    }
    let out = run(home, &["up", "--dry-run"]);
    assert!(out.status.success(), "{out:?}");
    let cost = String::from_utf8(out.stdout).unwrap();
    assert!(cost.contains("$20.70") && cost.contains("9h"), "{cost}");
}

#[test]
fn existing_files_and_symlinks_are_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let source = home.join("source.toml");
    fs::write(&source, example()).unwrap();
    let dest = home.join(DEST);
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    symlink(&source, &dest).unwrap();
    assert!(!run(home, IMPORT).status.success());
    assert_eq!(fs::read_to_string(source).unwrap(), example());
    fs::remove_file(&dest).unwrap();
    fs::write(&dest, "my settings").unwrap();
    assert!(!run(home, IMPORT).status.success());
    assert_eq!(fs::read_to_string(&dest).unwrap(), "my settings");
}

#[test]
fn invalid_sources_produce_no_config_or_secret_echo() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    for text in [
        example().replace("2.3", "nan"),
        example().replace("9h", "20m"),
        example().replace("9h", "49h"),
        example().replace(&"ab".repeat(32), "placeholder"),
        example().replace("images/model.bin", "images/model.bin?sig=PRIVATE-SENTINEL"),
        example().replace("max_dph = 2.3", "max_dph = PRIVATE-SENTINEL"),
        example().replace("max_dph = 2.3", "max_dph = \"PRIVATE-SENTINEL\""),
    ] {
        fs::write(home.join("source.toml"), text).unwrap();
        assert!(!run(home, IMPORT).status.success());
        assert!(!home.join(DEST).exists());
    }
}

#[test]
fn deadline_accepts_up_to_48_hours() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::write(home.join("source.toml"), example().replace("9h", "48h")).unwrap();
    assert!(run(home, IMPORT).status.success());
    let out = run(home, &["up", "--dry-run"]);
    assert!(out.status.success(), "{out:?}");
    let cost = String::from_utf8(out.stdout).unwrap();
    assert!(cost.contains("$110.40"), "{cost}");
}

#[test]
fn cloud_config_rejects_unknown_settings() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::write(home.join("source.toml"), example()).unwrap();
    assert!(run(home, IMPORT).status.success());
    let path = home.join(DEST);
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str("\nshould_be_ignored = 'PRIVATE-SENTINEL'\n");
    fs::write(&path, text).unwrap();
    assert!(!run(home, &["up", "--dry-run"]).status.success());
}
