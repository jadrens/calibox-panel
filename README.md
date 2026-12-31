# calibox-panel

[English](README.en.md)

在 Linux 服务器上安装和管理 [calibox-core](https://github.com/jadrens/calibox-core) 的网页面板。面板本身不带内核：登录后选择一个版本，面板从 GitHub 下载、校验并安装。面板与内核各自更新，内核停止或无法启动时，面板仍可使用。

## 安装

需要 systemd，支持 x86_64 和 arm64：

```sh
curl -fsSL https://github.com/jadrens/calibox-panel/releases/latest/download/install.sh | sudo sh
```

默认只允许服务器本机访问。要让其他机器也能访问（使用 HTTPS），改用：

```sh
curl -fsSL https://github.com/jadrens/calibox-panel/releases/latest/download/install.sh | sudo sh -s -- -l 0.0.0.0:19191
```

命令会显示地址和密码，密码只显示一次。

- **只允许本机访问时**，在自己的电脑上运行 `ssh -L 19191:127.0.0.1:19191 <服务器>`，再打开 <http://127.0.0.1:19191>。
- **允许所有机器访问时**，面板自己生成证书，浏览器首次打开会提示不受信任。可以核对命令显示的 SHA-256 指纹，也可以在面板设置中换成自己的证书。防火墙需放行该端口。

登录后，在“版本”页安装内核。`/etc/calibox/config.yaml` 不存在时，会创建一份只在本机监听的初始配置；已有配置不会改动。首次安装的内核会立即启动，并在开机时自动启动。

如果已经用安装包（deb 或 rpm）装过 calibox-core，先卸载它，`/etc/calibox` 中的配置会保留。

忘记密码时，在服务器上运行 `sudo calibox-panel password` 重新生成。再次运行安装脚本会更新面板。

卸载面板和内核，保留 `/etc/calibox`：

```sh
curl -fsSL https://github.com/jadrens/calibox-panel/releases/latest/download/install.sh | sudo sh -s -- --uninstall
```

## 功能

| 页面 | 内容 |
| --- | --- |
| 概览 | 启动、停止、重启内核，设置开机启动，查看速率和告警 |
| 入站、用户 | 用表单修改，生成客户端配置、分享链接和二维码 |
| 流量、连接 | 历史流量和当前连接 |
| 日志 | 内核服务的日志，包括无法启动的原因 |
| 配置 | 直接编辑 YAML |
| 版本 | 安装、升级、降级内核，退回上一个版本，更新面板 |
| 面板设置 | 面板的地址、端口、证书、密码、下载代理和镜像 |

流量和连接来自内核的 [Web API](https://jadrens.github.io/calibox-core/zh/docs/other/webapi/)，需要在配置中开启 `api`。内核的 `api.secret` 不会发给浏览器。

## 安装和切换内核

1. 从 calibox-core 的 Releases 下载适合本机架构的安装包，与该版本的 `SHA256SUMS` 比对，不一致时不会解压。
2. 用新内核检查现在的配置。不接受时不做任何改动。
3. 切换版本并重启内核。新内核无法启动，或启动后很快退出时，自动恢复原来的版本。

内核原本停止时，切换后仍保持停止。面板保留现在和上一个版本，可以一键退回。含 tsubasa 的版本不可用于商业用途，默认安装不含 tsubasa 的标准版。

保存配置前会显示差异，并用内核检查。原文件另存为 `config.yaml.bak`。如果内核用新配置无法启动，面板会恢复原来的文件。

面板更新自己时，内核不受影响。新版面板无法启动时，自动恢复原来的版本。

### 代理和镜像

服务器不能直接访问 GitHub 时，在面板设置中填写其一：

- **下载代理**：例如 `socks5h://127.0.0.1:1080` 或 `http://127.0.0.1:8080`，用于全部下载。
- **下载镜像**：例如 `https://mirror.example`，加在安装包的 GitHub 地址前面。版本列表和校验和仍直接从 GitHub 获取，因此镜像无法替换安装包的内容。

## 文件

| 路径 | 内容 |
| --- | --- |
| `/etc/calibox/panel.yaml` | 面板的配置 |
| `/etc/calibox/config.yaml` | 内核的配置 |
| `/opt/calibox/panel/` | 面板的程序 |
| `/opt/calibox/core/` | 各版本的内核，`current` 指向正在使用的版本 |
| `/etc/systemd/system/calibox-{panel,core}.service` | 由 `calibox-panel setup` 写入 |

```yaml
# /etc/calibox/panel.yaml
listen: 127.0.0.1:19191
password: $argon2id$...                 # 密码的哈希，用 calibox-panel password 修改
# cert: /etc/ssl/panel.crt              # 证书和私钥。默认：监听本机以外的地址时自动生成
# key: /etc/ssl/panel.key
config: /etc/calibox/config.yaml
service: calibox-core.service
dir: /opt/calibox
# proxy: socks5h://127.0.0.1:1080       # 下载代理。默认不使用
# mirror: https://mirror.example        # 安装包的下载镜像。默认不使用
```

手动修改后，运行 `sudo systemctl restart calibox-panel`。

## 安全

- 面板以 root 运行，登录后可以安装内核并修改它的全部配置，请妥善保管密码。
- 监听本机以外的地址时始终使用 HTTPS。
- 同一来源 5 分钟内最多尝试登录 10 次。登录状态保持 7 天，重启面板或修改密码后失效。
- 只通过 HTTPS 下载，拒绝转到其他协议的重定向。
- 放在反向代理后面时，需要传递原来的 `Host` 请求头，并支持 WebSocket。

## 开发

需要 Rust 和 [Bun](https://bun.sh/) 1.4 以上：

```sh
cd web
bun install
bun run build         # 页面，输出到 ./public
bun run build:demo    # 带示例数据的页面，输出到 ./dist-demo
bun run typecheck && bun run lint && bun run format:check && bun run test
cd ..
cargo test
```

`tools/build.sh` 构建静态的安装包，`tests/e2e/run.sh` 在带 systemd 的容器中测试它（需要 podman 或 docker）。

发布：更新 `Cargo.toml` 中的版本，合并到 `main` 后推送同名标签，例如 `v0.2.0`。手动运行 Release 工作流时，只构建和测试，不发布。

| 请求 | 用途 |
| --- | --- |
| `POST /api/login`、`POST /api/logout` | 会话 Cookie |
| `GET /api/status`、`POST /api/service` | 内核的状态；启动、停止、重启、设置开机启动 |
| `GET /api/logs` | 内核服务的日志 |
| `GET`、`PUT /api/config`，`POST /api/config/check` | 内核的配置 |
| `GET /api/versions`、`GET /api/versions/list` | 已安装的版本和进行中的安装；可安装的版本 |
| `POST /api/versions/{core,rollback,panel}` | 安装内核、退回、更新面板 |
| `GET`、`PUT /api/settings` | 面板的设置 |
| `/core/*` | 内核的 Web API |

除登录外都需要会话。会改动内容的请求还需要 `X-Calibox-Panel` 请求头，其他网站无法发送它。

## 许可证

[GPL-3.0-or-later](LICENSE)
