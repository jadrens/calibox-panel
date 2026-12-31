# calibox-panel

[中文](README.md)

A web panel that installs and manages [calibox-core](https://github.com/jadrens/calibox-core) on a Linux server. It comes without a core: sign in, choose a version, and the panel downloads it from GitHub, verifies it and installs it. The panel and the core are updated independently. The panel still works when the core is stopped or does not start.

## Installation

It needs systemd and runs on x86_64 and arm64:

```sh
curl -fsSL https://github.com/jadrens/calibox-panel/releases/latest/download/install.sh | sudo sh
```

By default, only the server itself can reach the panel. To let other machines reach it, with HTTPS, use this instead:

```sh
curl -fsSL https://github.com/jadrens/calibox-panel/releases/latest/download/install.sh | sudo sh -s -- -l 0.0.0.0:19191
```

The command shows the address and the password. It shows the password only once.

- **Only for the server itself**: run `ssh -L 19191:127.0.0.1:19191 <server>` on your computer, then open <http://127.0.0.1:19191>.
- **For all machines**: the panel makes its own certificate, so the browser warns the first time. Compare the SHA-256 fingerprint that the command shows, or set your own certificate in the panel settings. The firewall must allow the port.

After signing in, install a core on the Versions page. If there is no `/etc/calibox/config.yaml`, the command creates a first one that only listens on the server itself. An existing one stays as it is. The first core starts at once, and at every boot.

If calibox-core is installed from a package (deb or rpm), remove that first. Its configuration in `/etc/calibox` stays.

If you forget the password, run `sudo calibox-panel password` on the server for a new one. Running the installation script again updates the panel.

To remove the panel and the cores, but keep `/etc/calibox`:

```sh
curl -fsSL https://github.com/jadrens/calibox-panel/releases/latest/download/install.sh | sudo sh -s -- --uninstall
```

## Pages

| Page | Content |
| --- | --- |
| Overview | Starts, stops and restarts the core, now or at boot. Shows speed and warnings |
| Inbounds, Users | Forms to edit them. Client configurations, share links and QR codes |
| Traffic, Connections | Past traffic and present connections |
| Logs | The log of the core service, including why it did not start |
| Configuration | The YAML file itself |
| Versions | Installs, upgrades and downgrades the core, goes back to the previous version, updates the panel |
| Panel | Address, port, certificate and password of the panel, proxy and mirror for downloads |

Traffic and connections come from the [web API](https://jadrens.github.io/calibox-core/en/docs/other/webapi/) of the core, so `api` must be on in its configuration. The browser never gets `api.secret`.

## Installing and switching cores

1. The panel downloads the package for this machine from the releases of calibox-core and compares it with `SHA256SUMS` of that release. If they differ, it does not unpack the package.
2. The new core checks the present configuration. If it does not accept it, nothing changes.
3. The panel switches the version and restarts the core. If the new core does not start, or stops again soon, the old version comes back.

A core that was stopped stays stopped. The panel keeps the present and the previous version, so that one click goes back. The edition with tsubasa must not be used commercially. The default is the standard edition without it.

Before it saves a configuration, the panel shows the differences and lets the core check them. It keeps the old file as `config.yaml.bak`. If the core does not start with the new configuration, the panel restores the old file.

An update of the panel does not touch the core. If the new panel does not start, the old one comes back.

### Proxy and mirror

If the server cannot reach GitHub directly, set one of these in the panel settings:

- **Proxy**: for all downloads, such as `socks5h://127.0.0.1:1080` or `http://127.0.0.1:8080`.
- **Mirror**: goes in front of the GitHub address of a package, such as `https://mirror.example`. The list of versions and the checksums still come from GitHub itself, so a mirror cannot replace what is in a package.

## Files

| Path | Content |
| --- | --- |
| `/etc/calibox/panel.yaml` | Settings of the panel |
| `/etc/calibox/config.yaml` | Configuration of the core |
| `/opt/calibox/panel/` | The panel itself |
| `/opt/calibox/core/` | The installed cores. `current` leads to the one in use |
| `/etc/systemd/system/calibox-{panel,core}.service` | Written by `calibox-panel setup` |

```yaml
# /etc/calibox/panel.yaml
listen: 127.0.0.1:19191
password: $argon2id$...                 # hash, change it with calibox-panel password
# cert: /etc/ssl/panel.crt              # certificate and key. Default: made by the panel, unless only this machine can reach it
# key: /etc/ssl/panel.key
config: /etc/calibox/config.yaml
service: calibox-core.service
dir: /opt/calibox
# proxy: socks5h://127.0.0.1:1080       # proxy for downloads. Default: none
# mirror: https://mirror.example        # mirror for packages. Default: none
```

After editing it by hand, run `sudo systemctl restart calibox-panel`.

## Security

- The panel runs as root, and whoever signs in can install cores and change their whole configuration. Keep the password safe.
- It always uses HTTPS on addresses that other machines can reach.
- One source can try 10 passwords in 5 minutes. A session lasts 7 days, or until the panel restarts or the password changes.
- It only downloads over HTTPS, and refuses redirects to anything else.
- A reverse proxy in front must pass on the original `Host` header and support WebSocket.

## Development

Requires Rust and [Bun](https://bun.sh/) 1.4+:

```sh
cd web
bun install
bun run build         # pages in ./public
bun run build:demo    # pages with sample data in ./dist-demo
bun run typecheck && bun run lint && bun run format:check && bun run test
cd ..
cargo test
```

`tools/build.sh` builds the static package, and `tests/e2e/run.sh` tests it in a container with systemd. The test needs podman or docker.

To publish a release, change the version in `Cargo.toml`, merge it into `main` and push a tag of that name, such as `v0.2.0`. Started by hand, the Release workflow builds and tests, but does not publish.

| Request | Purpose |
| --- | --- |
| `POST /api/login`, `POST /api/logout` | Session cookie |
| `GET /api/status`, `POST /api/service` | State of the core. Start, stop, restart, enable, disable |
| `GET /api/logs` | Log of the core service |
| `GET`, `PUT /api/config`, `POST /api/config/check` | Configuration of the core |
| `GET /api/versions`, `GET /api/versions/list` | Installed versions and the running installation. Available versions |
| `POST /api/versions/{core,rollback,panel}` | Install a core, go back, update the panel |
| `GET`, `PUT /api/settings` | Settings of the panel |
| `/core/*` | Web API of the core |

All of them except the login need the session. Requests that change something also need the header `X-Calibox-Panel`, which other sites cannot send.

## License

[GPL-3.0-or-later](LICENSE)
