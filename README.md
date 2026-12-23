# matrixctl – Matrix for one Linux host

matrixctl is a Rust CLI for deploying, updating, and recovering a Matrix server on Docker or Podman. Choose localhost, private LAN with HTTPS, or a public domain.

Synapse stores chat history and attachments. Element Web includes the Element Call widget.
LiveKit forwards group audio and video, and lk-jwt-service checks Matrix room membership.
Coturn provides a relay for clients using classic one-to-one Matrix calls. Caddy serves
the web client, Matrix API and LiveKit signaling on one origin.

## Install matrixctl

The Rust binary contains the six-service Compose definition and configuration
templates. It runs on Linux and uses the local Docker CLI with Compose v2
or rootful Podman with podman-compose. Install curl, coreutils, and OpenSSL.
Install skopeo for optional registry discovery. Python is only used by the
integration tests and the backwards-compatible setup.py launcher.

With the Linux x86-64 release (glibc 2.34+), unpack it and run `./matrixctl --help`.
To build from source use Rust 1.89+ and Cargo.

```sh
cargo build --locked --release
install -Dm755 target/release/matrixctl "$HOME/.local/bin/matrixctl"
```

The source checkout also contains a small `./matrixctl` launcher that runs
the Rust CLI via Cargo. The default deployment directory is the current
working directory. With a binary on PATH you can instead run the following
from anywhere.

```sh
matrixctl -d "$HOME/matrix-local" init local
matrixctl -d "$HOME/matrix-local" doctor
matrixctl -d "$HOME/matrix-local" up --wait
matrixctl -d "$HOME/matrix-local" user
```

## Choose one mode

Keep the same engine, account and project directory. For Podman add
`--engine podman` before `init`, or set `ENGINE=podman`. The initial
choice is saved under .matrixctl/. The default is Docker. For an existing
six-service installation point `-d` at its directory, specify the existing
engine and run `doctor` then `up --wait`. Skip initialization.

| Mode | Run one initialization command | Open |
|---|---|---|
| Only this computer | `./matrixctl init local` | http://127.0.0.1:8088 |
| Private network, no DNS | `./matrixctl init lan 192.168.1.50` | https://192.168.1.50:8443 |
| Public DNS, address on host | `./matrixctl init public matrix.example.org 203.0.113.10` | https://matrix.example.org |
| Public DNS behind NAT | `./matrixctl init public matrix.example.org 203.0.113.10 --bind 192.168.1.50` | https://matrix.example.org |

Substitute your actual addresses. Local and LAN accept `--port`. All modes
accept `--upload 250` to change the 100 MiB per-file limit. Pick a stable
address before creating accounts. The server name forms part of every Matrix ID.
Changing it later requires migration. Initialization refuses to overwrite private/.

## Start and sign in

```sh
./matrixctl up --wait
./matrixctl ps
./matrixctl check
./matrixctl user
```

Wait for Synapse to finish initializing before running the checks. Use
`./matrixctl logs` for startup errors. Run `./matrixctl user` once for each
account, choose a strong password and decline administrator access for ordinary
users. Public registration and federation are disabled. Open the URL printed by
initialization and sign in with the local username. Use separate browser profiles
for simultaneous accounts. Enter the same full URL as the custom homeserver in
other clients that support the current MatrixRTC endpoints.

Create a private room, invite two other users and have both join. Use the call
button in the room, grant camera and microphone access, then join from the other
profiles. Mute extra microphones and speakers on a shared machine to avoid feedback.
Use Element's attachment button to share files. For sensitive conversations
enable encryption and configure recovery on each account.

To stop, run `./matrixctl down`. To start again run `./matrixctl up`.
Equivalent engine commands are `docker compose -f compose.yaml up -d` or
`podman-compose -f compose.yaml up -d`.

## Maintenance

| Task | Command |
|---|---|
| Show address and server name | `./matrixctl info` |
| Inspect container state | `./matrixctl status` |
| Follow one service | `./matrixctl logs synapse --follow --tail 50` |
| Stop or resume containers | `./matrixctl stop`, `./matrixctl start` |
| Restart one service | `./matrixctl restart turn` |
| Check client, API and signaling | `./matrixctl check --wait 90` |
| Show configured upstream images | `./matrixctl images` |
| Query available stable tags | `./matrixctl outdated` |
| Download images only | `./matrixctl pull` |
| Show LAN certificate fingerprints and expiration | `./matrixctl cert` |
| Create a local recovery point | `./matrixctl backup` |
| List recovery points | `./matrixctl backups` |

Use `--help` with any command. Service names are synapse, web, proxy,
turn, livekit and rtc-auth. Only one state-changing command may run at a
time per directory. Avoid running external Compose operations concurrently.

### Update images

Schedule downtime. The full stack must be running. Inspect release notes
and available disk space first. Budget space for both data volumes, the old
and new images, and another copy of the volumes for recovery.

```sh
./matrixctl outdated
./matrixctl update
./matrixctl update --set proxy=2.11.9-alpine
./matrixctl update --set proxy=2.11.9-alpine --apply
```

The example pins Caddy to a particular version. Repeat `--set SERVICE=TAG`
to change several tags. Without `--apply` the command only prints the plan.
With `--apply` it pulls all six target images and compares local image IDs.
Floating tags can advance. Pinned versions change only by explicit tag
selection. The registry query is advisory and ignores prereleases. It
does not establish compatibility. The utility never upgrades itself,
the host runtime, or deployment templates as part of an image update.

If a change is needed, matrixctl tags the active images for recovery,
stops the stack, archives both volumes and the configuration, then
recreates the services. It checks HTTP readiness and the running images.
A failed pull leaves running containers alone. An archive error triggers
a restart attempt. Failed recreation or readiness triggers automatic
recovery. A recovered failed update still exits nonzero. Any writes made
after the snapshot remain in the displaced volumes. Avoid client traffic
throughout the maintenance window.

### Restore a local recovery point

```sh
./matrixctl backups
./matrixctl rollback SNAPSHOT_ID
./matrixctl rollback SNAPSHOT_ID --apply
```

Use the printed ID. The first rollback command verifies checksums and
local image tags. With `--apply` it restores into fresh named volumes,
validates Compose, switches the deployment and starts the saved images.
The previous volumes remain intact. Previous configuration is under
`.matrixctl/before-*`. After rollback, Compose uses external volumes
and local image tags. The next update uses the recorded upstream references.

Recovery points in `backups/` contain plaintext secrets, account data
and attachments. Use only trusted snapshots. Checksums detect accidental
damage and do not authenticate a backup. Protect these directories. Keep
the engine's `localhost/matrixctl/*` tags. The image layers are **not**
copied into the snapshots. This is same-host recovery. Keep separate
encrypted off-host backups and image exports for disaster recovery.
No automatic pruning is performed. Incomplete backups have a .partial-
prefix. After an interrupted operation inspect `status`, logs and
`backups` before proceeding. A power failure during the configuration swap
can require manual restoration from the printed previous directory.

## Network and TLS

- **Local** uses loopback HTTP, a browser secure-context exception. Use the exact
  127.0.0.1 URL. Only clients on this machine can reach the stack. The local
  relay permits loopback peers. Use only trusted accounts and keep it local.
- **LAN** needs a stable IPv4 assigned to the host. Copy only
  `private/trust/ca.crt` over a trusted channel and trust it as a root CA in
  each participating browser or OS. Compare the SHA-256 fingerprint using
  `openssl x509 -in private/trust/ca.crt -fingerprint -sha256 -noout`.
  Never distribute the server key. The leaf expires after 365 days. The
  generator discards the CA signing key. For rotation run `./matrixctl backup`,
  `./matrixctl down` and `./matrixctl cert --rotate`. Replace the CA on
  all clients and start with `./matrixctl up --wait`. Some mobile apps reject user-installed roots.
- **Public** requires an A record and inbound 80/443 TCP for automatic TLS.
  Omit AAAA on this IPv4 setup. Forward ports unchanged through NAT. The
  authorization service itself must reach the public URL, so use split DNS or
  NAT hairpinning where needed. Restrict LAN traffic to your local subnet.

| Purpose | Ports for remote clients |
|---|---|
| Web, API and signaling | TCP 8443 for LAN, TCP 80 and 443 for public |
| LiveKit media | UDP 7882 and TCP 7881 |
| Classic TURN | UDP and TCP 3478, UDP 49160–49259 |

Keep loopback services 18008, 18082, 7880 and 8080 free. The stack uses host
networking except for the web container. LiveKit's TCP fallback can listen on
all interfaces in LAN and public modes. Apply host firewall rules accordingly.
Local mode disables the TCP fallback. Classic coturn does not provide TURN/TLS
for LiveKit. Networks blocking both group media ports may prevent calls.

## Tests

From source, run `cargo test --locked` for offline CLI and recovery tests.
The update failure tests use a simulated engine to inject errors.


Use three disposable users. Tests create private unencrypted rooms, messages,
a random attachment and login sessions. Use Python 3.13 on the client machine.

```sh
python3 -m venv /tmp/matrix-check
. /tmp/matrix-check/bin/activate
python -m pip install -r requirements-test.txt
python -m unittest -v
# For LAN, use the trusted CA file copied from the server
# export REQUESTS_CA_BUNDLE=/path/to/ca.crt
python group_smoke.py http://127.0.0.1:8088 alice bob charlie
python smoke.py http://127.0.0.1:8088 alice bob
```

Use the deployment URL instead of the local example on other networks.
The LiveKit SDK also needs to trust the LAN CA in its own TLS store.
Allow time for login rate limits between repeated runs. The group test checks
that an invited user is denied a token before joining and checks reception of
all twelve remote streams. It uses synthetic media through the MatrixRTC token
API and LiveKit SDK. It does not automate browser device permissions or
verify end-to-end encryption. The two-user test checks classic call signaling,
TURN relay candidates, messaging and authenticated file download.

## Operations and limitations

This single-host setup uses SQLite and in-memory LiveKit state. Use it for
small groups. Active calls terminate during restarts. Stop the stack and
back up the entire private/ directory and Compose volumes named matrix
and certificates together. The matrix volume contains the signing key,
SQLite database and media. Never run down with -v unless intentionally
discarding data. Keep secrets outside source control and keep the project
directory private. Individual configuration files inside private/ are readable
by container users. Keep the parent directory at mode 0700.

Switching engines creates separate volumes. Run only one stack at a time.
If the old three-service deployment already has data, keep using
`docker compose -f compose.legacy.yaml` or `podman-compose -f compose.legacy.yaml`
with its original configuration until you have backed up and planned migration.
The old Caddy welcome rule must be `respond / "Matrix homeserver" 200` to
avoid intercepting Matrix API requests. Never replace an existing identity
with a freshly initialized one.

For configuration references see the [official authorization service deployment guide](https://github.com/element-hq/lk-jwt-service/blob/v0.11.0/docs/deployment.md)
and [Element Call self-hosting guide](https://github.com/element-hq/element-call/blob/main/docs/self_hosting.md).

## Verification scope

The local test used Synapse, Caddy, classic TURN, the authorization service
and LiveKit on loopback with synthetic clients. The three-user test passed
all twelve stream checks. The default TURN port is 3478.

The LAN test used an Alpine Linux VM with Docker Engine
29.5.2 and rootful Podman 5.7.0. The web container uses a network-namespace
sysctl so its unprivileged nginx process can bind TCP 80 inside the container.
Its only published host port is 127.0.0.1:18082. Keep the web service on its
own bridge network. The other services use host networking.

Public DNS and ACME issuance, rootless engines, mobile devices, real cameras
and microphones, and cross-network media require site-specific testing.

Both engines served the LAN configuration, bundled call widget, LiveKit route
and Synapse API over verified HTTPS. Each denied a non-member and issued
three tokens after room join. Media checks were separate from the VM's
HTTPS checks.

## Rust CLI verification

The Rust CLI was exercised in a disposable VM with both container engines.
Docker ran a real image update from the floating Caddy tag to 2.11.9-alpine.
The CLI created a recovery point, recreated the six services and checked
the running image IDs. The saved data marker survived that update.
LAN certificate rotation was tested in a separate deployment directory.

Backup tests wrote a marker to the Synapse volume, backed up both named
volumes, changed the marker, restored into new volumes and read back the
original marker on Docker and Podman. The Podman test used separate ports
while both deployments ran in the VM. Automatic failure recovery was tested
using an engine double. A real registry update was exercised on Docker only.


## Building a release

Run `./scripts/package.sh` from the checkout on Linux. It builds from
the current Git commit and excludes uncommitted changes. Verify with
`sha256sum -c dist/SHA256SUMS` from the repository root. The output
includes the standalone executable, a Linux archive under `dist/` and
`matrix-stack.tar.gz` for the source. Keep these as release assets.

## License

[MIT](LICENSE) covers matrixctl and its project files. The independently
distributed container images and third-party dependencies retain their
own licenses.
