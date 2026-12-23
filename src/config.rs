use super::*;
use serde_json::json;
use std::{
    io::Read,
    net::Ipv4Addr,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
};

#[derive(clap::Subcommand)]
pub enum Mode {
    /// Loopback only. No DNS or TLS required
    Local {
        #[arg(long, default_value_t = 8088)]
        port: u16,
    },
    /// Private network with a generated local CA
    Lan {
        address: Ipv4Addr,
        #[arg(long, default_value_t = 8443)]
        port: u16,
    },
    /// Public DNS with automatic HTTPS
    Public {
        domain: String,
        address: Ipv4Addr,
        #[arg(long)]
        bind: Option<Ipv4Addr>,
    },
}

pub fn secret() -> Result<String> {
    let mut bytes = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn mkdir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("create {}", dir.display()))
}

fn cert(dir: &Path, address: Ipv4Addr) -> Result<()> {
    let ssl = |args: &[&str]| run(Command::new("openssl").current_dir(dir).args(args));
    fs::write(
        dir.join("extensions"),
        format!(
            "subjectAltName=IP:{address}\nextendedKeyUsage=serverAuth\nauthorityKeyIdentifier=keyid:always\nsubjectKeyIdentifier=hash\n"
        ),
    )?;
    ssl(&[
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-keyout",
        "ca.key",
        "-out",
        "trust/ca.crt",
        "-days",
        "3650",
        "-subj",
        "/CN=Matrix LAN Root",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign,cRLSign",
        "-addext",
        "subjectKeyIdentifier=hash",
    ])?;
    ssl(&[
        "req",
        "-new",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-keyout",
        "tls/server.key",
        "-out",
        "server.csr",
        "-subj",
        &format!("/CN={address}"),
    ])?;
    ssl(&[
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "trust/ca.crt",
        "-CAkey",
        "ca.key",
        "-set_serial",
        "1",
        "-out",
        "tls/server.crt",
        "-days",
        "365",
        "-extfile",
        "extensions",
    ])?;
    for f in ["ca.key", "extensions", "server.csr"] {
        fs::remove_file(dir.join(f))?;
    }
    Ok(())
}

pub fn init(mode: Mode, upload: u32) -> Result<()> {
    ensure!(
        !Path::new("private").try_exists()?,
        "private/ already exists. Refusing to replace keys"
    );
    let local_only = matches!(mode, Mode::Local { .. });
    let lan = matches!(mode, Mode::Lan { .. });
    let (domain, public, local, port) = match mode {
        Mode::Local { port } => (
            "127.0.0.1".into(),
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::LOCALHOST,
            port,
        ),
        Mode::Lan { address, port } => (address.to_string(), address, address, port),
        Mode::Public {
            domain,
            address,
            bind,
        } => {
            ensure!(
                domain.len() <= 253
                    && domain.contains('.')
                    && domain.split('.').all(|l| !l.is_empty()
                        && l.len() <= 63
                        && !l.starts_with('-')
                        && !l.ends_with('-')
                        && l.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
                    && domain
                        .rsplit('.')
                        .next()
                        .unwrap()
                        .bytes()
                        .all(|b| b.is_ascii_lowercase()),
                "Invalid DNS name"
            );
            (domain, address, bind.unwrap_or(address), 443)
        }
    };
    ensure!(
        local_only
            || [public, local].iter().all(|a| !a.is_loopback()
                && !a.is_unspecified()
                && !a.is_multicast()
                && !a.is_broadcast()),
        "Expected a unicast IPv4 address"
    );
    ensure!(
        !matches!(port, 0 | 3478 | 7880 | 7881 | 8080 | 18008 | 18082) && upload > 0,
        "Invalid port or upload limit"
    );
    let server = if port == 443 && !local_only {
        domain.clone()
    } else {
        format!("{domain}:{port}")
    };
    let base = format!("http{}://{server}", if local_only { "" } else { "s" });
    let sfu = format!("{}/livekit", base.replacen("http", "ws", 1));
    let external = if public == local {
        public.to_string()
    } else {
        format!("{public}/{local}")
    };
    let relay = if local_only {
        "allow-loopback-peers".into()
    } else {
        format!("allowed-peer-ip={local}")
    };
    let tcp = if local_only { 0 } else { 7881 };
    let tls = if lan {
        "tls /tls/server.crt /tls/server.key"
    } else {
        ""
    };
    let trust = if lan {
        "SSL_CERT_FILE=/trust/ca.crt"
    } else {
        ""
    };
    let options = if lan || local_only {
        "auto_https off"
    } else {
        ""
    };
    let (shared, registration, macaroon, as_token, hs_token, key) = (
        secret()?,
        secret()?,
        secret()?,
        secret()?,
        secret()?,
        secret()?,
    );
    let dir = PathBuf::from(format!(".matrixctl/init-{}", &secret()?[..16]));
    mkdir(&dir)?;
    let result = (|| -> Result<()> {
        for d in ["tls", "trust"] {
            fs::create_dir(dir.join(d))?;
        }
        if lan {
            cert(&dir, local)?;
        }
        macro_rules! template {($file:literal,$($arg:ident),+)=>{fs::write(dir.join($file),format!(include_str!(concat!("../templates/",$file)), $($arg=$arg),+))?};}
        template!(
            "homeserver.yaml",
            server,
            base,
            registration,
            macaroon,
            domain,
            upload,
            shared,
            sfu
        );
        template!("registration.yaml", as_token, hs_token);
        template!("turnserver.conf", domain, local, external, shared, relay);
        template!("livekit.yaml", public, local_only, local, tcp, key);
        template!("rtc.env", sfu, server, trust);
        template!("Caddyfile", options, base, local, tls);
        fs::write(dir.join("sfu-secret"), key)?;
        fs::write(
            dir.join("element.json"),
            serde_json::to_vec_pretty(&json!({
            "default_server_config":{"m.homeserver":{"base_url":base,"server_name":server}},
            "disable_custom_urls":true,"disable_guests":true,"element_call":{"disable":false,"use_exclusively":true}
            }))?,
        )?;
        for name in [
            "homeserver.yaml",
            "registration.yaml",
            "turnserver.conf",
            "livekit.yaml",
            "Caddyfile",
            "sfu-secret",
            "element.json",
            "trust",
            "tls",
            "trust/ca.crt",
            "tls/server.crt",
        ] {
            let path = dir.join(name);
            if path.exists() {
                fs::set_permissions(
                    &path,
                    fs::Permissions::from_mode(if path.is_dir() { 0o755 } else { 0o644 }),
                )?;
            }
        }
        fs::set_permissions(dir.join("rtc.env"), fs::Permissions::from_mode(0o600))?;
        if !Path::new(COMPOSE).try_exists()? {
            fs::write(COMPOSE, include_bytes!("../compose.yaml"))?;
        }
        fs::rename(&dir, "private")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    result?;
    println!("Element and Matrix: {base}\nUser IDs: @name:{server}");
    Ok(())
}

pub fn certificate(rotate: bool) -> Result<()> {
    let dir = Path::new("private");
    ensure!(
        dir.join("trust/ca.crt").is_file(),
        "No generated LAN certificate"
    );
    if rotate {
        let cfg = element()?;
        let host = cfg["default_server_config"]["m.homeserver"]["server_name"]
            .as_str()
            .context("Missing server name")?;
        let address = host.split(':').next().unwrap().parse::<Ipv4Addr>()?;
        let temp = PathBuf::from(format!(".matrixctl/cert-{}", &secret()?[..12]));
        mkdir(&temp)?;
        for sub in ["tls", "trust"] {
            fs::create_dir(temp.join(sub))?;
        }
        if let Err(err) = cert(&temp, address) {
            let _ = fs::remove_dir_all(&temp);
            return Err(err);
        }
        for sub in ["tls", "trust"] {
            fs::rename(dir.join(sub), temp.join(format!("previous-{sub}")))?;
            fs::rename(temp.join(sub), dir.join(sub))?;
        }
        println!(
            "Previous credentials kept in {}. Recreate the stack and replace the trusted CA on clients.",
            temp.display()
        );
    }
    for f in ["trust/ca.crt", "tls/server.crt"] {
        run(Command::new("openssl").current_dir(dir).args([
            "x509",
            "-in",
            f,
            "-subject",
            "-dates",
            "-sha256",
            "-fingerprint",
            "-noout",
        ]))?;
    }
    Ok(())
}
