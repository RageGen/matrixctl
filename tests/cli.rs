use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Deployment(PathBuf);
impl Deployment {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "matrixctl-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn call(&self, args: &[&str], ok: bool) -> String {
        let result = Command::new(env!("CARGO_BIN_EXE_matrixctl"))
            .arg("-d")
            .arg(&self.0)
            .env_remove("ENGINE")
            .args(args)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.status.success(), ok, "{args:?}: {text}");
        text
    }
    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.0.join(file)).unwrap()
    }
}
impl Drop for Deployment {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn fresh_and_immutable() {
    let dir = Deployment::new();
    dir.call(&["init", "local", "--port", "8990", "--upload", "15"], true);
    let before = dir.read("private/homeserver.yaml");
    assert!(before.contains("15M"));
    assert_eq!(
        fs::metadata(dir.0.join("private"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    dir.call(&["init", "local"], false);
    assert_eq!(before, dir.read("private/homeserver.yaml"));
    assert!(dir.call(&["info"], true).contains("127.0.0.1:8990"));
    assert!(
        dir.call(&["--engine", "podman", "down"], false)
            .contains("uses docker")
    );
}
#[test]
fn invalid_arguments_leave_no_secrets() {
    for args in [
        &["init", "lan", "127.0.0.1"][..],
        &["init", "public", "matrix.invalid/path", "203.0.113.2"],
        &["init", "local", "--port", "8080"],
        &["init", "local", "--upload", "0"],
    ] {
        let d = Deployment::new();
        d.call(args, false);
        assert!(!d.0.join("private").exists());
    }
}
#[test]
fn plan_has_no_side_effects() {
    let d = Deployment::new();
    d.call(&["init", "local"], true);
    let original = d.read("compose.yaml");
    let plan = d.call(&["update", "--set", "proxy=2.11.9-alpine"], true);
    assert!(plan.contains("caddy:2.11.9-alpine"));
    for tag in ["unknown=1", "proxy=bad/tag", "synapse=--help", "turn="] {
        d.call(&["update", "--set", tag], false);
    }
    assert_eq!(d.read("compose.yaml"), original);
    assert!(!d.0.join("backups").exists());
}
#[test]
fn snapshot_path_is_scoped() {
    let d = Deployment::new();
    assert!(
        d.call(&["rollback", "../outside", "--apply"], false)
            .contains("Invalid snapshot ID")
    );
    let b = d.0.join("backups/123-abcd");
    fs::create_dir_all(b.join("private")).unwrap();
    for name in [
        "SHA256SUMS",
        "manifest.json",
        "compose.yaml",
        "certificates.tar",
        "matrix.tar",
    ] {
        fs::write(b.join(name), "tampered").unwrap();
    }
    assert!(
        d.call(&["rollback", "123-abcd", "--apply"], false)
            .contains("checksum mismatch")
    );
    assert!(!d.0.join("compose.yaml").exists());
}
#[test]
fn exclusive_lock() {
    let d = Deployment::new();
    d.call(&["init", "local"], true);
    let lock = fs::File::open(d.0.join(".matrixctl")).unwrap();
    lock.lock().unwrap();
    assert!(
        d.call(&["backup"], false)
            .contains("Another management operation")
    );
    d.call(&["info"], true);
}
#[test]
fn shared_secrets_are_fresh_and_consistent() {
    let mut previous = String::new();
    for _ in 0..2 {
        let d = Deployment::new();
        d.call(
            &[
                "--engine",
                "podman",
                "init",
                "public",
                "matrix.example.org",
                "203.0.113.5",
                "--bind",
                "10.0.0.5",
            ],
            true,
        );
        let hs: serde_json::Value =
            serde_yaml_ng::from_str(&d.read("private/homeserver.yaml")).unwrap();
        let key = hs["turn_shared_secret"].as_str().unwrap();
        assert_ne!(previous, key);
        assert_eq!(key.len(), 64);
        previous = key.to_string();
        let turn = d.read("private/turnserver.conf");
        assert!(turn.contains(key) && turn.contains("external-ip=203.0.113.5/10.0.0.5"));
        assert_eq!(d.read(".matrixctl/engine"), "podman");
    }
}

fn update_trial(fault: &str) -> (Deployment, String) {
    let d = Deployment::new();
    d.call(&["init", "local"], true);
    for (name, script) in [
        ("docker", include_str!("engine.sh")),
        (
            "curl",
            r#"#!/bin/sh
case "$*" in
  */config.json) cat private/element.json ;;
  */versions) echo '{"versions":["v1.1"]}' ;;
  */index.html) echo '<html></html>' ;;
  *) echo OK ;;
esac
"#,
        ),
    ] {
        let f = d.0.join(name);
        fs::write(&f, script).unwrap();
        fs::set_permissions(f, fs::Permissions::from_mode(0o700)).unwrap();
    }
    for id in ["old", "new"] {
        let containers: Vec<_> = ["synapse", "turn", "livekit", "proxy", "web", "rtc-auth"]
            .iter()
            .map(|name| {
                serde_json::json!({
                  "Image":id,"State":{"Running":true},
                  "Config":{"Labels":{"com.docker.compose.service":name}},
                  "Mounts":[{"Type":"volume","Name": if *name=="synapse" {"old_matrix"} else {"old_certificates"},"Destination":"/data"}]
                })
            })
            .collect();
        fs::write(
            d.0.join(format!("{id}.json")),
            serde_json::to_vec(&containers).unwrap(),
        )
        .unwrap();
    }
    fs::copy(d.0.join("old.json"), d.0.join("active.json")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_matrixctl"))
        .current_dir(&d.0)
        .env_remove("ENGINE")
        .env("FAULT", fault)
        .env("PATH", format!("{}:/usr/bin:/bin", d.0.display()))
        .args(["update", "--set", "web=v1.2.3", "--apply"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.success(), fault.is_empty(), "{log}");
    (d, log)
}

#[test]
fn pull_failure_never_stops_stack() {
    let (d, _) = update_trial("pull");
    assert!(!d.read("trace").contains("compose -f compose.yaml stop"));
    assert!(!d.0.join("backups").exists());
}
#[test]
fn archive_failure_restarts_previous_containers() {
    let (d, _) = update_trial("archive");
    assert!(d.read("trace").contains("compose -f compose.yaml start"));
    assert!(!d.read("trace").contains("--force-recreate"));
    assert!(d.call(&["backups"], true).is_empty());
}
#[test]
fn update_reconciles_desired_version() {
    let (d, _) = update_trial("");
    assert!(d.read("compose.yaml").contains("element-web:v1.2.3"));
    assert!(!d.call(&["backups"], true).is_empty());
}
#[test]
fn failed_recreation_attempts_recovery_into_fresh_volumes() {
    let (d, log) = update_trial("recreate");
    assert!(log.contains("Previous deployment recovered"), "{log}");
    let trace = d.read("trace");
    assert_eq!(trace.matches("volume create matrixctl_").count(), 2);
    assert!(trace.contains("compose -f compose.yaml down"));
    assert!(d.read("compose.yaml").contains("localhost/matrixctl/web:"));
    assert_eq!(d.read("active.json"), d.read("old.json"));
}
