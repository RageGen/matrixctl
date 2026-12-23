use super::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

type Map = BTreeMap<String, String>;
const VOLUMES: [&str; 2] = ["matrix", "certificates"];

fn load(path: &Path) -> Result<Value> {
    Ok(serde_yaml_ng::from_str(&fs::read_to_string(path)?)?)
}
fn save(path: &Path, value: &Value) -> Result<()> {
    let tmp = path.with_extension("yaml.tmp");
    fs::write(&tmp, serde_yaml_ng::to_string(value)?)?;
    fs::rename(tmp, path)?;
    Ok(())
}
fn refs(doc: &Value) -> Result<Map> {
    let mut images = Map::new();
    for name in SERVICES {
        let s = &doc["services"][name];
        let image = s["x-matrixctl-source"]
            .as_str()
            .or_else(|| s["image"].as_str())
            .context("Expected six-service Matrix Compose file")?;
        images.insert(name.into(), image.into());
    }
    Ok(images)
}
pub fn images() -> Result<()> {
    for (k, v) in refs(&load(Path::new(COMPOSE))?)? {
        println!("{k:12} {v}");
    }
    Ok(())
}

fn plan(doc: &Value, tags: Vec<String>) -> Result<Map> {
    let mut images = refs(doc)?;
    for pair in tags {
        let (name, tag) = pair.split_once('=').context("Expected SERVICE=TAG")?;
        ensure!(
            !tag.is_empty()
                && tag.len() <= 128
                && !tag.starts_with(['.', '-'])
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "Invalid image tag"
        );
        let image = images.get_mut(name).context("Unknown service")?;
        let (repo, _) = image.rsplit_once(':').context("Image needs a tag")?;
        ensure!(!repo.contains('@'), "Cannot retag digest");
        *image = format!("{repo}:{tag}");
    }
    Ok(images)
}

struct Running {
    images: Map,
    volumes: Map,
}
fn running(e: Engine) -> Result<Running> {
    let ids = output(e.compose().args(["ps", "-q"]))?;
    ensure!(!ids.is_empty(), "No running deployment");
    let mut images = Map::new();
    let mut volumes = Map::new();
    let raw = output(e.cmd().arg("inspect").args(ids.split_whitespace()))?;
    let containers: Vec<Value> = serde_json::from_str(&raw)?;
    for c in containers {
        let name = c["Config"]["Labels"]["com.docker.compose.service"]
            .as_str()
            .context("Missing Compose service label")?;
        ensure!(
            SERVICES.contains(&name) && c["State"]["Running"] == true,
            "Unexpected or stopped service: {name}"
        );
        let image = c["Image"].as_str().context("Missing container image ID")?;
        ensure!(
            images.insert(name.into(), image.into()).is_none(),
            "Duplicate service: {name}"
        );
        if let Some(volume) = match name {
            "synapse" => Some("matrix"),
            "proxy" => Some("certificates"),
            _ => None,
        } {
            let mount = c["Mounts"]
                .as_array()
                .context("Missing mounts")?
                .iter()
                .find(|m| m["Destination"] == "/data" && m["Type"] == "volume")
                .context("Missing /data named volume")?;
            volumes.insert(
                volume.into(),
                mount["Name"]
                    .as_str()
                    .context("Volume name missing")?
                    .into(),
            );
        }
    }
    ensure!(
        images.len() == SERVICES.len() && volumes.len() == 2,
        "Start the full stack before taking a snapshot"
    );
    Ok(Running { images, volumes })
}

pub fn verify_running(e: Engine) -> Result<()> {
    running(e)?;
    println!("All six containers are running");
    Ok(())
}

fn new_id() -> Result<String> {
    Ok(format!(
        "{}-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        &config::secret()?[..8]
    ))
}
fn tag(id: &str, name: &str) -> String {
    format!("localhost/matrixctl/{name}:{id}")
}

fn volume_tar(e: Engine, image: &str, volume: &str, path: &Path, restore: bool) -> Result<()> {
    let mut c = e.cmd();
    c.args([
        "run",
        "--rm",
        "--network",
        "none",
        "--user",
        "0",
        "--entrypoint",
        "/bin/tar",
        "-v",
        &format!("{volume}:/snapshot:{}", if restore { "rw" } else { "ro" }),
    ]);
    if restore {
        c.arg("-i").stdin(File::open(path)?);
    } else {
        c.stdout(File::create_new(path)?);
    }
    c.args([image, "-C", "/snapshot"]);
    if restore {
        c.args(["-xf", "-"]);
    } else {
        c.args(["-cf", "-", "."]);
    }
    run(&mut c)
}

fn checksum(dir: &Path) -> Result<String> {
    let mut paths = vec![
        "compose.yaml".into(),
        "manifest.json".into(),
        "matrix.tar".into(),
        "certificates.tar".into(),
    ];
    fn collect(dir: &Path, rel: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
        for item in fs::read_dir(dir.join(rel))? {
            let item = item?;
            let name = rel.join(item.file_name());
            let kind = item.file_type()?;
            ensure!(
                kind.is_dir() || kind.is_file(),
                "Unsupported file in private/"
            );
            if kind.is_dir() {
                collect(dir, &name, files)?;
            } else {
                files.push(name);
            }
        }
        Ok(())
    }
    collect(dir, Path::new("private"), &mut paths)?;
    paths.sort();
    output(Command::new("sha256sum").current_dir(dir).args(paths))
}

fn snapshot(e: Engine, r: &Running) -> Result<String> {
    let id = new_id()?;
    let root = Path::new("backups");
    if !root.exists() {
        config::mkdir(root)?;
    }
    let stage = root.join(format!(".partial-{id}"));
    config::mkdir(&stage)?;
    fs::copy(COMPOSE, stage.join(COMPOSE))?;
    run(Command::new("cp").args(["-a", "private"]).arg(&stage))?;
    for (name, image) in &r.images {
        run(e.cmd().args(["tag", image, &tag(&id, name)]))?;
    }
    fs::write(
        stage.join("manifest.json"),
        serde_json::to_vec_pretty(
            &json!({"engine":e.name(),"images":r.images,"volumes":r.volumes}),
        )?,
    )?;
    println!("Stopping services for consistent volume copies");
    let capture = (|| -> Result<()> {
        run(e.compose().arg("stop"))?;
        for name in VOLUMES {
            volume_tar(
                e,
                &tag(&id, "proxy"),
                &r.volumes[name],
                &stage.join(format!("{name}.tar")),
                false,
            )?;
        }
        fs::write(stage.join("SHA256SUMS"), checksum(&stage)?)?;
        fs::rename(&stage, root.join(&id))?;
        Ok(())
    })();
    if let Err(err) = capture {
        if let Err(restart) = run(e.compose().arg("start")) {
            bail!("{err:#}. Failed to resume stack: {restart:#}");
        }
        return Err(err);
    }
    println!("Snapshot: backups/{id}");
    Ok(id)
}

pub fn backup(e: Engine) -> Result<()> {
    let r = running(e)?;
    snapshot(e, &r)?;
    run(e.compose().arg("start"))?;
    wait(180)?;
    verify_running(e)
}

pub fn list() -> Result<()> {
    if !Path::new("backups").exists() {
        return Ok(());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir("backups")? {
        let path = entry?.path();
        if path.join("SHA256SUMS").is_file() && !entry_hidden(&path) {
            entries.push(path);
        }
    }
    entries.sort();
    for path in entries {
        println!("{}", path.file_name().unwrap().to_string_lossy());
    }
    Ok(())
}
fn entry_hidden(p: &Path) -> bool {
    p.file_name()
        .is_some_and(|x| x.as_encoded_bytes().starts_with(b"."))
}

fn id_of(e: Engine, image: &str) -> Result<String> {
    let result: Vec<Value> =
        serde_json::from_str(&output(e.cmd().args(["image", "inspect", image]))?)?;
    let obj = result.first().context("Image not found")?;
    Ok(obj
        .get("Id")
        .or_else(|| obj.get("ID"))
        .and_then(Value::as_str)
        .context("Missing image ID")?
        .to_owned())
}
fn same(a: &str, b: &str) -> bool {
    a.trim_start_matches("sha256:") == b.trim_start_matches("sha256:")
}

pub fn update(e: Engine, tags: Vec<String>, apply: bool) -> Result<()> {
    let mut doc = load(Path::new(COMPOSE))?;
    let before = refs(&doc)?;
    let desired = plan(&doc, tags)?;
    for (name, image) in &desired {
        println!("{name:12} {} -> {image}", before[name]);
    }
    if !apply {
        println!("Preview only. Use --apply to pull and compare image IDs.");
        return Ok(());
    }
    e.validate()?;
    let current = running(e)?;
    let mut changed = false;
    let mut selected = Map::new();
    for (name, image) in &desired {
        run(e.cmd().args(["pull", image]))?;
        let desired_id = id_of(e, image)?;
        selected.insert(name.clone(), desired_id.clone());
        if !same(&desired_id, &current.images[name]) || doc["services"][name]["image"] != *image {
            changed = true;
        }
        let service = &mut doc["services"][name];
        service["image"] = image.clone().into();
        service
            .as_object_mut()
            .unwrap()
            .remove("x-matrixctl-source");
    }
    if !changed {
        println!("All configured images are current.");
        return Ok(());
    }
    let id = snapshot(e, &current)?;
    let apply_update = (|| -> Result<()> {
        save(Path::new(COMPOSE), &doc)?;
        e.validate()?;
        run(e.compose().args(["up", "-d", "--force-recreate"]))?;
        wait(180)?;
        let actual = running(e)?;
        for (name, id) in &selected {
            ensure!(
                same(&actual.images[name], id),
                "Unexpected image running for {name}"
            );
        }
        Ok(())
    })();
    if let Err(error) = apply_update {
        eprintln!("Update failed: {error:#}. Recovering snapshot {id}");
        rollback(e, &id, true)
            .with_context(|| format!("Recovery failed. Retry rollback {id} --apply"))?;
        bail!("Update failed. Previous deployment recovered from {id}");
    }
    println!("Updated. To revert: matrixctl rollback {id} --apply");
    Ok(())
}

pub fn rollback(e: Engine, id: &str, apply: bool) -> Result<()> {
    ensure!(
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
        "Invalid snapshot ID"
    );
    let root = Path::new("backups").join(id);
    let expected =
        fs::read_to_string(root.join("SHA256SUMS")).context("Snapshot missing or incomplete")?;
    ensure!(expected == checksum(&root)?, "Snapshot checksum mismatch");
    let manifest: Value = serde_json::from_slice(&fs::read(root.join("manifest.json"))?)?;
    ensure!(manifest["engine"] == e.name(), "Wrong snapshot engine");
    let mut doc = load(&root.join(COMPOSE))?;
    let sources = refs(&doc)?;
    for (name, source) in sources {
        let saved = tag(id, &name);
        let expected = manifest["images"][&name]
            .as_str()
            .context("Missing saved image ID")?;
        ensure!(
            same(&id_of(e, &saved)?, expected),
            "Missing or changed recovery image: {saved}"
        );
        doc["services"][&name]["image"] = saved.into();
        doc["services"][&name]["x-matrixctl-source"] = source.into();
    }
    println!(
        "Verified {id}. This replaces active configuration and data with the saved state. Original volumes are retained."
    );
    if !apply {
        println!("Use --apply to proceed.");
        return Ok(());
    }
    let nonce = new_id()?;
    let previous = PathBuf::from(format!(".matrixctl/before-{nonce}"));
    config::mkdir(&previous)?;
    fs::copy(COMPOSE, previous.join(COMPOSE))?;
    run(Command::new("cp")
        .arg("-a")
        .arg(root.join("private"))
        .arg(previous.join("restored")))?;
    for name in VOLUMES {
        let volume = format!("matrixctl_{name}_{nonce}");
        run(e.cmd().args(["volume", "create", &volume]))?;
        volume_tar(
            e,
            &tag(id, "proxy"),
            &volume,
            &root.join(format!("{name}.tar")),
            true,
        )?;
        doc["volumes"][name] = json!({"external":true,"name":volume});
    }
    let candidate = Path::new(".matrixctl-restore.yaml");
    save(candidate, &doc)?;
    let mut validate = e.cmd();
    match e {
        Engine::Docker => {
            validate.arg("compose");
        }
        Engine::Podman => validate = Command::new("podman-compose"),
    }
    run(validate
        .arg("-f")
        .arg(candidate)
        .arg("config")
        .stdout(Stdio::null()))?;
    println!("Previous configuration: {}", previous.display());
    run(e.compose().arg("down"))?;
    fs::rename("private", previous.join("private"))?;
    fs::rename(previous.join("restored"), "private")?;
    fs::rename(candidate, COMPOSE)?;
    run(e.compose().args(["up", "-d"]))?;
    wait(180)?;
    let actual = running(e)?;
    for name in VOLUMES {
        ensure!(
            doc["volumes"][name]["name"] == actual.volumes[name],
            "Recovered volume mismatch for {name}"
        );
    }
    println!("Recovered {id}");
    Ok(())
}

// Only suggest stable numeric releases in the same tag family.
fn version(tag: &str, prefix: &str, suffix: &str) -> Option<[u64; 3]> {
    let core = tag.strip_prefix(prefix)?.strip_suffix(suffix)?;
    let mut parts = core.split('.');
    let mut v = [0; 3];
    for n in &mut v {
        let s = parts.next()?;
        if !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *n = s.parse().ok()?;
    }
    parts.next().is_none().then_some(v)
}

pub fn outdated() -> Result<()> {
    let mut errors = 0;
    for (name, image) in refs(&load(Path::new(COMPOSE))?)? {
        let (repo, current) = image.rsplit_once(':').context("Missing image tag")?;
        let prefix = if current.starts_with('v') { "v" } else { "" };
        let suffix = if current.ends_with("-alpine") {
            "-alpine"
        } else {
            ""
        };
        let tags = output(Command::new("skopeo").args(["list-tags", &format!("docker://{repo}")]))
            .and_then(|s| Ok(serde_json::from_str::<Value>(&s)?));
        let tags = match tags {
            Ok(tags) => tags,
            Err(err) => {
                eprintln!("{name}: {err}");
                errors += 1;
                continue;
            }
        };
        let latest = tags["Tags"]
            .as_array()
            .context("Invalid registry response")?
            .iter()
            .filter_map(|t| {
                let t = t.as_str()?;
                Some((version(t, prefix, suffix)?, t))
            })
            .max();
        match latest {
            Some((v, tag)) if version(current, prefix, suffix).is_some_and(|old| old < v) => {
                println!("{name:12} {current} -> {tag}  (--set {name}={tag})")
            }
            Some((_, tag)) => println!("{name:12} configured {current}, highest stable tag {tag}"),
            None => println!("{name:12} {current} (no matching stable tags)"),
        }
    }
    ensure!(errors == 0, "{errors} registry lookups failed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_tags_are_numeric_and_family_specific() {
        assert!(version("v1.10.0", "v", "") > version("v1.9.8", "v", ""));
        assert_eq!(version("2.11.9-alpine", "", "-alpine"), Some([2, 11, 9]));
        for t in ["1.0.0", "v1.0.0-rc1", "v2", "v1.0.0.1", "vlatest"] {
            assert!(version(t, "v", "").is_none());
        }
    }

    #[test]
    fn updates_after_rollback_use_upstream_repository() {
        let mut doc: Value = serde_yaml_ng::from_str(include_str!("../compose.yaml")).unwrap();
        doc["services"]["turn"]["x-matrixctl-source"] = "docker.io/coturn/coturn:4".into();
        doc["services"]["turn"]["image"] = "localhost/matrixctl/turn:123".into();
        assert_eq!(
            plan(&doc, vec!["turn=4.19.2".into()]).unwrap()["turn"],
            "docker.io/coturn/coturn:4.19.2"
        );
    }
}
