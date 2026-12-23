mod config;
mod maintenance;
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::Value;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const COMPOSE: &str = "compose.yaml";
const SERVICES: [&str; 6] = ["synapse", "proxy", "turn", "web", "livekit", "rtc-auth"];

#[derive(Clone, Copy, ValueEnum, Debug)]
enum Engine {
    Docker,
    Podman,
}
impl Engine {
    fn name(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }
    fn cmd(self) -> Command {
        Command::new(self.name())
    }
    fn compose(self) -> Command {
        let mut cmd = match self {
            Self::Docker => {
                let mut cmd = self.cmd();
                cmd.arg("compose");
                cmd
            }
            Self::Podman => Command::new("podman-compose"),
        };
        cmd.args(["-f", COMPOSE]);
        cmd
    }
    fn validate(self) -> Result<()> {
        run(self.compose().arg("config").stdout(Stdio::null()))
    }
}

#[derive(Parser)]
#[command(
    version,
    about = "Manage a single-host Matrix and Element Call deployment"
)]
struct Cli {
    /// Deployment directory
    #[arg(long, short = 'd', global = true, default_value = ".")]
    dir: PathBuf,
    /// Select the engine for a new or unmanaged deployment
    #[arg(long, short = 'e', global = true, env = "ENGINE")]
    engine: Option<Engine>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Generate a fresh deployment without replacing existing secrets
    Init {
        #[arg(long, global = true, default_value_t = 100)]
        upload: u32,
        #[command(subcommand)]
        mode: config::Mode,
    },
    /// Start or reconcile containers
    Up {
        #[arg(long)]
        wait: bool,
    },
    /// Remove containers and networks, retaining named volumes
    Down,
    /// Stop containers, retaining them
    Stop,
    /// Start stopped containers
    Start,
    /// Restart running services
    Restart {
        #[arg(value_parser=SERVICES)]
        service: Option<String>,
    },
    /// Show container status
    #[command(alias = "ps")]
    Status,
    /// Read recent service logs
    Logs {
        #[arg(value_parser=SERVICES)]
        service: Option<String>,
        #[arg(short, long)]
        follow: bool,
        #[arg(long, default_value_t = 100)]
        tail: u32,
    },
    /// Register a local user interactively
    User,
    /// Check the web client, API and calling routes
    Check {
        #[arg(long, default_value_t = 0)]
        wait: u64,
    },
    /// Validate dependencies and Compose configuration
    Doctor,
    /// Display the client address and server identity
    Info,
    /// List configured images
    Images,
    /// Query registry tags for stable releases (requires skopeo)
    Outdated,
    /// Show LAN certificate details, or rotate keys and CA while down
    Cert {
        #[arg(long)]
        rotate: bool,
    },
    /// Download configured images without restarting
    Pull,
    /// Back up running services, with a short outage
    Backup,
    /// List complete local recovery points
    Backups,
    /// Preview or apply stack image updates, optionally changing selected tags
    Update {
        #[arg(long = "set", value_name = "SERVICE=TAG")]
        tags: Vec<String>,
        #[arg(long)]
        apply: bool,
    },
    /// Recover a trusted local snapshot into fresh volumes
    #[command(alias = "restore")]
    Rollback {
        id: String,
        #[arg(long)]
        apply: bool,
    },
}

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd
        .status()
        .with_context(|| format!("starting {:?}", cmd.get_program()))?;
    ensure!(status.success(), "{cmd:?} failed ({status})");
    Ok(())
}
fn output(cmd: &mut Command) -> Result<String> {
    let o = cmd
        .output()
        .with_context(|| format!("starting {:?}", cmd.get_program()))?;
    ensure!(
        o.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&o.stderr).trim()
    );
    Ok(String::from_utf8(o.stdout)?.trim().to_owned())
}

fn element() -> Result<Value> {
    Ok(serde_json::from_slice(
        &fs::read("private/element.json")
            .context("Missing configuration. Run matrixctl init first")?,
    )?)
}
fn info() -> Result<()> {
    let config = element()?;
    let hs = &config["default_server_config"]["m.homeserver"];
    println!("Element: {}\nServer: {}", hs["base_url"], hs["server_name"]);
    Ok(())
}

fn check() -> Result<()> {
    let config = element()?;
    let base = config["default_server_config"]["m.homeserver"]["base_url"]
        .as_str()
        .context("missing base URL")?;
    let get = |url: &str| -> Result<String> {
        let mut c = Command::new("curl");
        c.args(["-q", "-fsS", "--max-time", "10", "--noproxy", "*"]);
        if Path::new("private/trust/ca.crt").exists() {
            c.args(["--cacert", "private/trust/ca.crt"]);
        }
        output(c.arg("--").arg(url))
    };
    let versions: Value = serde_json::from_str(&get(&format!("{base}/_matrix/client/versions"))?)?;
    ensure!(
        versions["versions"]
            .as_array()
            .is_some_and(|v| !v.is_empty()),
        "Invalid Matrix response"
    );
    ensure!(
        serde_json::from_str::<Value>(&get(&format!("{base}/config.json"))?)? == config,
        "Wrong Element configuration"
    );
    ensure!(
        get(&format!("{base}/widgets/element-call/index.html"))?.contains("<html"),
        "Missing call widget"
    );
    let registration: Value =
        serde_yaml_ng::from_str(&fs::read_to_string("private/registration.yaml")?)?;
    let auth = registration["io.element.msc4512.proxy_url"]
        .as_str()
        .context("Missing RTC authorization URL")?;
    get(&format!("{auth}/healthz"))?;
    ensure!(
        get(&format!("{base}/livekit/"))? == "OK",
        "Invalid LiveKit response"
    );
    println!("Synapse, Element, RTC authorization and LiveKit ready at {base}");
    Ok(())
}

fn wait(seconds: u64) -> Result<()> {
    let start = Instant::now();
    loop {
        match check() {
            Ok(()) => return Ok(()),
            Err(e) if start.elapsed().as_secs() >= seconds => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_secs(3)),
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if matches!(cli.action, Action::Init { .. }) {
        fs::create_dir_all(&cli.dir)?;
    }
    std::env::set_current_dir(&cli.dir).context("deployment directory unavailable")?;
    let state = Path::new(".matrixctl");
    if !state.exists() {
        config::mkdir(state)?;
    }
    let engine_file = state.join("engine");
    let saved = if engine_file.try_exists()? {
        Some(fs::read_to_string(&engine_file)?)
    } else {
        None
    };
    let engine = cli.engine.unwrap_or(match saved.as_deref() {
        Some("podman") => Engine::Podman,
        Some("docker") | None => Engine::Docker,
        _ => bail!("Invalid saved engine"),
    });
    let mutating = !matches!(
        cli.action,
        Action::Info
            | Action::Status
            | Action::Logs { .. }
            | Action::Outdated
            | Action::Cert { rotate: false }
            | Action::Images
            | Action::Check { .. }
            | Action::Doctor
            | Action::Backups
    );
    let lock = File::open(state)?;
    if mutating {
        lock.try_lock()
            .context("Another management operation is running")?;
        if let Some(name) = saved {
            ensure!(
                engine.name() == name,
                "This deployment uses {name}. Use another directory for a different engine"
            );
        }
    }
    let mut c = engine.compose();
    match cli.action {
        Action::Init { mode, upload } => {
            config::init(mode, upload)?;
            fs::write(engine_file, engine.name())?;
            Ok(())
        }
        Action::Up { wait: ready } => {
            engine.validate()?;
            run(c.args(["up", "-d"]))?;
            fs::write(engine_file, engine.name())?;
            if ready {
                wait(180)?;
                maintenance::verify_running(engine)?;
            }
            Ok(())
        }
        Action::Down => run(c.arg("down")),
        Action::Stop => run(c.arg("stop")),
        Action::Start => run(c.arg("start")),
        Action::Restart { service } => run(c.arg("restart").args(service)),
        Action::Status => run(c.arg("ps")),
        Action::Logs {
            service,
            follow,
            tail,
        } => {
            c.args(["logs", "--tail", &tail.to_string()]);
            if follow {
                c.arg("-f");
            }
            run(c.args(service))
        }
        Action::User => run(c.args([
            "exec",
            "synapse",
            "register_new_matrix_user",
            "-c",
            "/config/homeserver.yaml",
            "http://127.0.0.1:18008",
        ])),
        Action::Check { wait: n } => wait(n),
        Action::Info => info(),
        Action::Doctor => {
            for name in ["curl", "openssl", "sha256sum", "cp"] {
                run(Command::new(name)
                    .arg(if name == "openssl" {
                        "version"
                    } else {
                        "--version"
                    })
                    .stdout(Stdio::null()))?;
            }
            run(engine.cmd().arg("info").stdout(Stdio::null()))?;
            engine.validate()?;
            info()?;
            println!("{} and Compose configuration OK", engine.name());
            Ok(())
        }
        Action::Pull => run(c.arg("pull")),
        Action::Images => maintenance::images(),
        Action::Outdated => maintenance::outdated(),
        Action::Cert { rotate } => {
            if rotate {
                ensure!(
                    output(c.args(["ps", "-q"]))?.is_empty(),
                    "Run down before rotating LAN certificates"
                );
            }
            config::certificate(rotate)
        }
        Action::Backup => maintenance::backup(engine),
        Action::Backups => maintenance::list(),
        Action::Update { tags, apply } => maintenance::update(engine, tags, apply),
        Action::Rollback { id, apply } => maintenance::rollback(engine, &id, apply),
    }
}
