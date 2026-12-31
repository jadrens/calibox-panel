"""Runs as root in the container. Uses the real releases first, then a stand-in for GitHub."""

import glob
import hashlib
import http.server
import io
import json
import os
from pathlib import Path
import re
import socketserver
import ssl
import subprocess
import tarfile
import threading
import time
import urllib.error
import urllib.request

BASE = "http://127.0.0.1:19191"
ARCHIVE = Path(glob.glob("/dist/calibox-panel-linux-*.tar.gz")[0])
PACKAGE = ARCHIVE.name.removesuffix(".tar.gz")
ARCH = PACKAGE.rsplit("-", 1)[1] if "arm64" in PACKAGE else "x86_64"
HOSTS = Path("/etc/hosts")
cookie = ""


def sh(*args, check=True, **options):
    done = subprocess.run(args, text=True, capture_output=True, **options)
    if check and done.returncode:
        raise AssertionError(f"{args}: {done.stdout}{done.stderr}")
    return done.stdout


def call(method, path, body=None):
    request = urllib.request.Request(BASE + path, method=method, headers={
        "Cookie": cookie, "X-Calibox-Panel": "1", "Content-Type": "application/json"},
        data=None if body is None else json.dumps(body).encode())
    try:
        with urllib.request.urlopen(request, timeout=130) as response:
            text = response.read()
            return response.status, json.loads(text) if text else None, response.headers
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read() or b"null"), error.headers


def get(path):
    status, body, _ = call("GET", path)
    assert status == 200, (path, status, body)
    return body


def login(password):
    global cookie
    for _ in range(50):
        try:
            status, _, headers = call("POST", "/api/login", {"password": password})
            break
        except (urllib.error.URLError, ConnectionError):
            time.sleep(0.2)
    assert status == 204, status
    cookie = headers["Set-Cookie"].split(";")[0]


def install(path, body=None, wanted="done"):
    status, answer, _ = call("POST", f"/api/versions/{path}", body or {})
    assert status == 202, (status, answer)
    # Only one at a time.
    assert call("POST", "/api/versions/core", {"tag": "v1", "edition": "standard"})[0] == 409
    while True:
        now = get("/api/versions")
        if now["job"]["step"] in ("done", "failed"):
            assert now["job"]["step"] == wanted, now
            return now
        time.sleep(0.2)


def active(unit="calibox-core"):
    return sh("systemctl", "is-active", unit, check=False).strip()


def save(content, apply=True):
    revision = get("/api/config")["revision"]
    return call("PUT", "/api/config", {"content": content, "revision": revision, "apply": apply})


def step(text):
    print(f"--- {text}", flush=True)


def real_releases():
    step("setup without a core")
    # Another program under the name of the core is refused.
    packaged = Path("/usr/lib/systemd/system/calibox-core.service")
    packaged.write_text("[Service]\nExecStart=/bin/true\n")
    with tarfile.open(ARCHIVE) as archive:
        archive.extractall("/root", filter="data")
    program = f"/root/{PACKAGE}/calibox-panel"
    refused = subprocess.run([program, "setup"], text=True, capture_output=True)
    assert refused.returncode and "remove the package" in refused.stderr.replace("\n", " "), refused
    assert not Path("/etc/calibox").exists() and not Path("/opt/calibox").exists()
    packaged.unlink()
    password = re.search(r"Password: (\S+)", sh(program, "setup")).group(1)
    login(password)
    status = get("/api/status")
    assert not status["installed"] and status["core"] is None, status
    assert active("calibox-panel") == "active" and active() == "inactive"
    assert "panel" in sh("curl", "-fsS", BASE + "/")
    code, body, _ = save("version: 2\n")
    assert code == 400 and "no core is installed" in body["message"], body
    mode = lambda path: oct(os.stat(path).st_mode & 0o777)
    assert (mode("/etc/calibox"), mode("/etc/calibox/panel.yaml")) == ("0o700", "0o600")

    step("install the core before the newest one")
    tags = [release["tag"] for release in get("/api/versions/list")["cores"]]
    print(tags)
    new, old = ({"tag": tag, "edition": "standard"} for tag in tags[:2])
    now = install("core", old)
    assert now["current"] == old and now["previous"] is None and now["job"]["message"] is None, now
    status = get("/api/status")
    assert status["service"] == {"state": "active", "enabled": True}, status
    assert status["core"].split()[1] == old["tag"].rsplit("v", 1)[1], status

    step("configuration, service and logs")
    first = get("/api/config")["content"]
    code, body, _ = save(first.replace("127.0.0.1:1080", "127.0.0.1:1081"))
    assert code == 200, body
    assert ":1081" in sh("ss", "-ltn")
    assert "version" in get("/core/version")
    code, body, _ = save(first.replace("socks5", "socks6"))
    assert code == 400, body
    # A port that is in use: accepted by the check, but the core does not start.
    code, body, _ = save(first.replace("127.0.0.1:1080", "127.0.0.1:19191"))
    assert code == 500 and "old configuration is back" in body["message"], body
    assert active() == "active"
    for action, state in (("stop", "inactive"), ("start", "active"), ("restart", "active")):
        assert call("POST", "/api/service", {"action": action})[0] == 204
        assert active() == state, action
    assert get("/api/logs")["lines"]

    step("upgrade, go back, other edition")
    now = install("core", new)
    assert (now["current"], now["previous"]) == (new, old), now
    assert get("/api/status")["core"].split()[1] == new["tag"].rsplit("v", 1)[1]
    now = install("rollback")
    assert (now["current"], now["previous"]) == (old, new), now
    now = install("core", {**new, "edition": "noncommercial"})
    assert now["previous"] == old and now["current"]["edition"] == "noncommercial", now
    folder = Path("/opt/calibox/core/current").resolve()
    assert (folder / "LICENSE-tsubasa").exists() and (folder / "calibox-cronet-helper").exists()
    assert len(list(Path("/opt/calibox/core").iterdir())) == 4
    now = install("core", new)
    assert active() == "active" and ":1081" in sh("ss", "-ltn")

    step("restart of the panel, also during a download")
    before = sh("systemctl", "show", "-p", "MainPID", "calibox-core")
    assert call("POST", "/api/versions/core", old)[0] == 202
    sh("systemctl", "restart", "calibox-panel")
    assert call("GET", "/api/status")[0] == 401, "sessions end"
    login(password)
    now = get("/api/versions")
    assert now["current"] == new and now["job"] is None, now
    assert not list(Path("/opt/calibox/core").glob(".new-*"))
    assert sh("systemctl", "show", "-p", "MainPID", "calibox-core") == before
    return password, new


class Files(http.server.BaseHTTPRequestHandler):
    """`files` maps a path to bytes, or to what the handler should do instead."""

    files = {}

    def do_GET(self):
        data = self.files.get(self.path)
        if callable(data):
            return data(self)
        self.send_response(200 if data is not None else 404)
        self.send_header("Content-Length", str(len(data or b"")))
        self.end_headers()
        self.wfile.write(data or b"")

    def log_message(self, *_):
        pass


def pack(folder, files):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        for name, data in files.items():
            info = tarfile.TarInfo(f"{folder}/{name}")
            info.size, info.mode = len(data), 0o755
            archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


def publish(repo, tag, package, files, sums=None, archive=None):
    data = pack(package, files)
    base = f"/jadrens/{repo}/releases/download/{tag}"
    Files.files[f"{base}/SHA256SUMS"] = (
        f"{hashlib.sha256(sums or data).hexdigest()}  {package}.tar.gz\n".encode())
    Files.files[f"{base}/{package}.tar.gz"] = archive or data
    return tag


def fake_github():
    step("a stand-in for GitHub")
    os.chdir("/root")
    names = "github.com api.github.com"
    new = ("openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
           "-nodes", "-days", "2")
    sh(*new, "-keyout", "ca.key", "-out", "ca.pem", "-subj", "/CN=test CA")
    sh(*new, "-keyout", "key.pem", "-out", "cert.pem", "-subj", "/CN=test", "-CA", "ca.pem",
       "-CAkey", "ca.key", "-addext", "basicConstraints=critical,CA:FALSE",
       "-addext", "subjectAltName=" + ",".join("DNS:" + name for name in names.split()))
    Path("/usr/local/share/ca-certificates/test.crt").write_bytes(Path("ca.pem").read_bytes())
    sh("update-ca-certificates")
    HOSTS.write_text(HOSTS.read_text() + f"127.0.0.1 {names}\n")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("cert.pem", "key.pem")
    server = socketserver.ThreadingTCPServer(("127.0.0.1", 443), Files, bind_and_activate=False)
    server.allow_reuse_address = server.daemon_threads = True
    server.server_bind()
    server.server_activate()
    server.socket = context.wrap_socket(server.socket, server_side=True)
    server.handle_error = lambda *_: None
    threading.Thread(target=server.serve_forever, daemon=True).start()


def broken_cores(now):
    step("broken downloads and cores")
    core = Path("/opt/calibox/core/current/calibox-core").read_bytes()

    def cut(handler):
        handler.send_response(200)
        handler.send_header("Content-Length", str(len(core)))
        handler.end_headers()
        handler.wfile.write(core[:1 << 20])

    def redirect(handler):
        handler.send_response(302)
        handler.send_header("Location", "http://github.com/evil.tar.gz")
        handler.send_header("Content-Length", "0")
        handler.end_headers()

    check = b'#!/bin/sh\nif [ "$1" = -V ]; then echo calibox-core 9; exit; fi\n'
    for tag, reason, files, options in (
        ("t-sum", "checksum", {"calibox-core": core}, {"sums": b"other"}),
        ("t-cut", "broke off", {"calibox-core": core}, {"archive": cut}),
        ("t-http", "without https", {"calibox-core": core}, {"archive": redirect}),
        ("t-foreign", "does not run", {"calibox-core": b"\x7fELF"}, {}),
        ("t-refuses", "does not accept", {"calibox-core": check + b"exit 1\n"}, {}),
        ("t-dies", "old one is back",
         {"calibox-core": check + b'[ "$1" = --check ] || { sleep 1; exit 1; }\n'}, {}),
    ):
        package = f"calibox-core-{tag}-linux-{ARCH}"
        publish("calibox-core", tag, package, files, **options)
        state = install("core", {"tag": tag, "edition": "standard"}, wanted="failed")
        print(state["job"]["message"])
        assert reason in state["job"]["message"], state
        assert state["current"] == now and active() == "active", state
        assert ":1081" in sh("ss", "-ltn")

    step("the panel is killed while a bad core starts")
    slow = check + b'[ "$1" = --check ] || sleep 1000\n'
    publish("calibox-core", "t-slow", f"calibox-core-t-slow-linux-{ARCH}", {"calibox-core": slow})
    assert call("POST", "/api/versions/core", {"tag": "t-slow", "edition": "standard"})[0] == 202
    for _ in range(100):
        if Path("/opt/calibox/core/pending").is_symlink():
            break
        time.sleep(0.1)
    time.sleep(1)
    assert active() == "activating"
    sh("systemctl", "kill", "-s", "KILL", "calibox-panel")
    for _ in range(150):
        if active() == "active" and active("calibox-panel") == "active":
            break
        time.sleep(0.2)
    assert active() == "active" and ":1081" in sh("ss", "-ltn")


def panel_updates(password):
    step("update of the panel")
    login(password)
    program = Path("/opt/calibox/panel/calibox-panel")
    version = get("/api/versions")["panel"]
    newer = version.rsplit(".", 1)[0] + "." + str(int(version[-1]) + 1)
    data = program.read_bytes()
    assert len(newer) == len(version)
    good = data.replace(version.encode(), newer.encode())
    bad = '#!/bin/sh\n[ "$1" = -V ] && echo calibox-panel 99.0.0 || exit 1\n'.encode()

    def update(tag, content):
        publish("calibox-panel", tag, PACKAGE, {"calibox-panel": content})
        Files.files["/repos/jadrens/calibox-panel/releases/latest"] = json.dumps(
            {"tag_name": tag}).encode()
        login(password)
        assert get("/api/versions/list?refresh=true")["panel"] == tag
        assert call("POST", "/api/versions/panel", {"tag": tag})[0] == 202
        for _ in range(60):
            time.sleep(0.5)
            try:
                if call("GET", "/api/versions")[0] == 401:
                    break
            except (urllib.error.URLError, ConnectionError):
                pass
        for _ in range(60):
            if active("calibox-panel-update") in ("inactive", "failed"):
                break
            time.sleep(0.5)
        login(password)
        return get("/api/versions")

    Files.files["/repos/jadrens/calibox-core/releases?per_page=50"] = b"[]"
    core = sh("systemctl", "show", "-p", "MainPID", "calibox-core")
    now = update("v99.0.0", bad)
    assert now["panel"] == version and "did not start" in now["updateError"], now
    assert program.read_bytes() == data
    now = update(f"v{newer}", good)
    assert now["updateError"] is None and program.read_bytes() == good, now
    # The compiler keeps some copies of the version where the replacement above does not find them.
    pid = sh("systemctl", "show", "-p", "MainPID", "--value", "calibox-panel").strip()
    assert sh(f"/proc/{pid}/exe", "-V").strip() == f"calibox-panel {newer}"
    assert sh("systemctl", "show", "-p", "MainPID", "calibox-core") == core, "the core kept running"


def script(password):
    step("install.sh: update and removal")
    sums = lambda name: f"{hashlib.sha256(ARCHIVE.read_bytes()).hexdigest()}  {name}\n".encode()
    base = "/jadrens/calibox-panel/releases/latest/download/"
    Files.files[base + ARCHIVE.name] = ARCHIVE.read_bytes()
    Files.files[base + "SHA256SUMS"] = b"0" * 64 + f"  {ARCHIVE.name}\n".encode()
    done = subprocess.run(["sh", "/install.sh"], text=True, capture_output=True)
    assert done.returncode and "checksum" in done.stderr, done
    Files.files[base + "SHA256SUMS"] = sums(ARCHIVE.name) + sums("other.tar.gz")
    assert "address and password are as before" in sh("sh", "/install.sh")
    login(password)
    assert get("/api/status")["service"]["state"] == "active"
    sh("sh", "/install.sh", "--uninstall")
    assert not Path("/opt/calibox").exists() and Path("/etc/calibox/config.yaml").exists()
    assert active() != "active" and active("calibox-panel") != "active"
    assert not os.path.lexists("/usr/local/bin/calibox-panel")


if __name__ == "__main__":
    secret, core_now = real_releases()
    fake_github()
    broken_cores(core_now)
    panel_updates(secret)
    script(secret)
    step("passed")
