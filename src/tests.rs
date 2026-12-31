use std::{fs, os::unix::fs::PermissionsExt, sync::Once};

use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

use super::*;

/// A core that refuses configurations with its own word. `#` starts what the service looks at.
fn core(version: &str, refused: &str, note: &str) -> String {
    format!(
        r#"#!/bin/sh
# {note}
if [ "$1" = -V ]; then echo "calibox-core {version}"; exit; fi
if grep -q {refused} "$3"; then echo "Error: $3: unknown field" >&2; exit 1; fi
"#
    )
}

const PASSWORD: &str = "correct horse";

/// Stand-ins for the programs that the panel runs. The service name is the directory of a test.
fn programs() -> PathBuf {
    static ONCE: Once = Once::new();
    let dir = std::env::temp_dir().join(format!("calibox-panel-test-{}", std::process::id()));
    ONCE.call_once(|| {
        fs::create_dir_all(&dir).unwrap();
        for (name, script) in [
            (
                "systemctl",
                r#"for dir; do :; done
echo "$1" >> "$dir/calls"
case $1 in
  show) echo "ActiveState=$(cat "$dir/state")"; echo UnitFileState=enabled ;;
  stop) echo inactive > "$dir/state" ;;
  start | restart)
    if grep -q broken "$dir/config.yaml" "$dir/dir/core/current/calibox-core"; then echo failed > "$dir/state"; echo "Job failed." >&2; exit 1; fi
    echo active > "$dir/state" ;;
esac"#,
            ),
            (
                "journalctl",
                r#"echo '{"__CURSOR":"c1","MESSAGE":"Error: Address in use","PRIORITY":"6","__REALTIME_TIMESTAMP":"5"}'"#,
            ),
        ] {
            let path = dir.join(name);
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
        // SAFETY: every test comes here first and waits for this one to finish.
        unsafe { std::env::set_var("PATH", path) };
    });
    dir
}

fn free() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

struct Test {
    dir: tempfile::TempDir,
    address: SocketAddr,
    client: Client,
}

impl Test {
    async fn start(config: &str) -> Self {
        programs();
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.yaml"), config).unwrap();
        fs::write(dir.path().join("state"), "active").unwrap();
        fs::write(dir.path().join("calls"), "").unwrap();
        let address = free();
        let mut settings = Settings::new(address, PASSWORD).unwrap();
        settings.dir = dir.path().join("dir");
        let core_dir = settings.dir.join("core/v1.1");
        fs::create_dir_all(&core_dir).unwrap();
        let program = core_dir.join("calibox-core");
        fs::write(&program, core("9.9", "invalid", "")).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let info = r#"{"tag":"v1","edition":"standard"}"#;
        fs::write(core_dir.join("release.json"), info).unwrap();
        std::os::unix::fs::symlink("v1.1", settings.dir.join("core/current")).unwrap();
        settings.github = Some(github().await);
        settings.config = dir.path().join("config.yaml");
        settings.service = dir.path().to_str().unwrap().to_owned();
        let path = dir.path().join("panel.yaml");
        settings.save(&path).unwrap();
        tokio::spawn(run(path));
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(HEADER, HeaderValue::from_static("1"));
        let client = Client::builder()
            .default_headers(headers)
            .danger_accept_invalid_certs(true)
            .no_proxy()
            .build()
            .unwrap();
        while tokio::net::TcpStream::connect(address).await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Self {
            dir,
            address,
            client,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    /// The cookie of a new session.
    async fn login(&self, base: &str, password: &str) -> Result<String, StatusCode> {
        let response = self
            .client
            .post(format!("{base}/api/login"))
            .json(&json!({ "password": password }))
            .send()
            .await
            .unwrap();
        match response.headers().get("set-cookie") {
            Some(cookie) => Ok(cookie
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned()),
            None => Err(response.status()),
        }
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        cookie: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let response = self
            .client
            .request(method, self.url(path))
            .header("cookie", cookie)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// Starts an installation and waits for its end.
    async fn install(&self, cookie: &str, path: &str, body: Value) -> Value {
        let (status, body) = self
            .send(Method::POST, &format!("/api/versions/{path}"), cookie, body)
            .await;
        assert_eq!(status, 202, "{body}");
        loop {
            let (_, versions) = self
                .send(Method::GET, "/api/versions", cookie, json!({}))
                .await;
            if ["done", "failed"].contains(&versions["job"]["step"].as_str().unwrap()) {
                return versions;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.dir.path().join(name)).unwrap()
    }
}

#[tokio::test]
async fn only_a_signed_in_browser_on_the_panel_gets_in() {
    let test = Test::start("a: 1\n").await;
    let base = test.url("");
    for path in [
        "/api/status",
        "/api/config",
        "/api/logs",
        "/api/settings",
        "/core/version",
    ] {
        let (status, _) = test
            .send(Method::GET, path, "calibox-panel=x", json!({}))
            .await;
        assert_eq!(status, 401, "{path}");
    }
    assert_eq!(
        test.login(&base, "wrong").await,
        Err(StatusCode::UNAUTHORIZED)
    );
    // A form of another site cannot add the header.
    let form = Client::builder().no_proxy().build().unwrap();
    let response = form.post(test.url("/api/logout")).send().await.unwrap();
    assert_eq!(response.status(), 403);

    let cookie = test.login(&base, PASSWORD).await.unwrap();
    let (status, body) = test
        .send(Method::GET, "/api/status", &cookie, json!({}))
        .await;
    assert_eq!(status, 200);
    assert_eq!(body["core"], "calibox-core 9.9");
    assert_eq!(
        body["service"],
        json!({ "state": "active", "enabled": true })
    );
    test.send(Method::POST, "/api/logout", &cookie, json!({}))
        .await;
    let (status, _) = test
        .send(Method::GET, "/api/status", &cookie, json!({}))
        .await;
    assert_eq!(status, 401);

    for _ in 0..10 {
        assert_eq!(
            test.login(&base, "wrong").await,
            Err(StatusCode::UNAUTHORIZED)
        );
    }
    assert_eq!(
        test.login(&base, PASSWORD).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
}

#[tokio::test]
async fn a_configuration_that_does_not_start_is_undone() {
    let test = Test::start("a: 1\n").await;
    let cookie = test.login(&test.url(""), PASSWORD).await.unwrap();
    let put = |content: &str, revision: &Value, apply: bool| {
        let body = json!({ "content": content, "revision": revision, "apply": apply });
        test.send(Method::PUT, "/api/config", &cookie, body)
    };
    let (_, first) = test
        .send(Method::GET, "/api/config", &cookie, json!({}))
        .await;
    assert_eq!(first["content"], "a: 1\n");
    let old = &first["revision"];

    let (status, body) = put("invalid\n", old, true).await;
    assert_eq!(
        (status.as_u16(), &body["message"]),
        (400, &json!("config.yaml: unknown field"))
    );
    let (status, _) = put("a: 2\n", &json!("0"), true).await;
    assert_eq!(status, 409);

    let (status, body) = put("broken\n", old, true).await;
    assert_eq!(status, 500);
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("old configuration is back"), "{message}");
    assert!(message.contains("Address in use"), "{message}");
    assert_eq!(test.file("config.yaml"), "a: 1\n");
    assert_eq!(test.file("state"), "active\n");

    let before = test.file("calls").matches("restart").count();
    let (status, body) = put("a: 2\n", old, false).await;
    assert_eq!(status, 200);
    assert_eq!(test.file("calls").matches("restart").count(), before);
    let (status, _) = put("a: 3\n", &body["revision"], true).await;
    assert_eq!(status, 200);
    assert_eq!(test.file("calls").matches("restart").count(), before + 1);
    assert_eq!(test.file("config.yaml"), "a: 3\n");
    assert_eq!(test.file("config.yaml.bak"), "a: 2\n");
    let names = fs::read_dir(test.dir.path()).unwrap();
    assert!(
        !names
            .flatten()
            .any(|f| f.file_name().to_string_lossy().contains("check"))
    );
}

#[tokio::test]
async fn the_panel_moves_to_an_address_only_if_it_works() {
    let test = Test::start("a: 1\n").await;
    let cookie = test.login(&test.url(""), PASSWORD).await.unwrap();
    let put = |listen: String, password: &str, new: Option<&str>| {
        let body = json!({ "listen": listen, "password": password, "new-password": new });
        test.send(Method::PUT, "/api/settings", &cookie, body)
    };
    let saved = test.file("panel.yaml");
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (status, _) = put(taken.local_addr().unwrap().to_string(), PASSWORD, None).await;
    assert_eq!(status, 400);
    let (status, _) = put(free().to_string(), "wrong password", None).await;
    assert_eq!(status, 403);
    let (status, _) = put(free().to_string(), PASSWORD, Some("short")).await;
    assert_eq!(status, 400);
    assert_eq!(test.file("panel.yaml"), saved);

    // The same port, but for all machines, so with TLS.
    let port = test.address.port();
    let (status, body) = put(
        format!("0.0.0.0:{port}"),
        PASSWORD,
        Some("another password"),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["url"], format!("https://0.0.0.0:{port}/"));
    let base = format!("https://127.0.0.1:{port}");
    let mode = fs::metadata(test.dir.path().join("panel.pem"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(
        test.login(&base, PASSWORD).await,
        Err(StatusCode::UNAUTHORIZED)
    );
    let new = test.login(&base, "another password").await.unwrap();
    let status = |cookie: String| {
        let request = test
            .client
            .get(format!("{base}/api/status"))
            .header("cookie", cookie);
        async { request.send().await.unwrap().status() }
    };
    assert_eq!(status(cookie.clone()).await, 401);
    assert_eq!(status(new).await, 200);
}

/// Answers one request like the core, and returns its head.
async fn answer(core: &TcpListener, status: &str) -> String {
    let (mut stream, _) = core.accept().await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    let reply = format!("HTTP/1.1 {status}\r\nContent-Length: 2\r\n\r\n{{}}");
    stream.write_all(reply.as_bytes()).await.unwrap();
    String::from_utf8(head).unwrap().to_lowercase()
}

#[tokio::test]
async fn the_core_gets_its_secret_from_the_panel() {
    let core = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = core.local_addr().unwrap();
    let config = format!("api: {{ enable: true, listen: '{address}', secret: s3cret }}\n");
    let test = Test::start(&config).await;
    let cookie = test.login(&test.url(""), PASSWORD).await.unwrap();

    let get = || {
        let path = "/core/connections/a%2Fb?x=1";
        test.send(Method::GET, path, &cookie, Value::Null)
    };
    let (head, (status, _)) = tokio::join!(answer(&core, "200 OK"), get());
    assert_eq!(status, 200);
    assert!(head.starts_with("get /connections/a%2fb?x=1 "), "{head}");
    assert!(head.contains("authorization: bearer s3cret"), "{head}");
    assert!(!head.contains("cookie"), "{head}");
    // Another secret in the core does not end the session of the browser.
    let (_, (status, _)) = tokio::join!(answer(&core, "401 Unauthorized"), get());
    assert_eq!(status, 502);

    let connect = |origin: String| {
        let mut request = format!("ws://{}/core/traffic", test.address)
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert("cookie", cookie.parse().unwrap());
        headers.insert("origin", origin.parse().unwrap());
        tokio_tungstenite::connect_async(request)
    };
    let foreign = connect("http://127.0.0.1:1".into()).await.unwrap_err();
    assert!(matches!(foreign, tungstenite::Error::Http(r) if r.status() == 403));
    let echo = async {
        let (stream, _) = core.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let message = socket.next().await.unwrap().unwrap();
        socket.send(message).await.unwrap();
        socket
    };
    let browser = async {
        let (mut socket, _) = connect(format!("http://{}", test.address)).await.unwrap();
        socket.send("hello".into()).await.unwrap();
        socket.next().await.unwrap().unwrap()
    };
    let (_core, message) = tokio::join!(echo, browser);
    assert_eq!(message.to_text().unwrap(), "hello");
}

/// Packages like those on GitHub, by tag. Some are bad in their own way.
async fn github() -> String {
    async fn file(Path((tag, name)): Path<(String, String)>) -> Response {
        let package = releases::core_package(&tag, Edition::Standard, releases::arch().unwrap());
        let script = match tag.as_str() {
            "v2" => core("2", "invalid", ""),
            "v3-picky" => core("3", "a:", ""),
            "v4-fails" => core("4", "invalid", "broken"),
            "v5-foreign" => "#!/bin/sh\nexit 1\n".to_owned(),
            _ => core("0", "invalid", ""),
        };
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(script.len() as u64);
        header.set_mode(0o755);
        let path = format!("{package}/calibox-core");
        builder
            .append_data(&mut header, path, script.as_bytes())
            .unwrap();
        let data = builder.into_inner().unwrap().finish().unwrap();
        if name == "SHA256SUMS" {
            let data = if tag == "v6-sum" { b"other" } else { &data[..] };
            return format!("{}  {package}.tar.gz\n", file::revision(data)).into_response();
        }
        match tag.as_str() {
            "v7-redirect" => {
                axum::response::Redirect::temporary("http://localhost:1/x").into_response()
            }
            "v8-cut" => {
                let body = axum::body::Body::from_stream(
                    futures_util::stream::iter([
                        Ok(data[..data.len() / 2].to_vec()),
                        Err(std::io::Error::other("cut")),
                    ])
                    .then(async |part| {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        part
                    }),
                );
                ([(header::CONTENT_LENGTH, data.len())], body).into_response()
            }
            _ => data.into_response(),
        }
    }
    let arch = releases::arch().unwrap();
    let release = |tag: &str| {
        let name = releases::core_package(tag, Edition::Standard, arch) + ".tar.gz";
        json!({ "tag_name": tag, "published_at": tag,
            "assets": [{ "name": name, "size": 5 }, { "name": "SHA256SUMS", "size": 5 }] })
    };
    let list = json!([release("v1"), release("v2")]);
    let app = Router::new()
        .route(
            "/repos/jadrens/calibox-core/releases",
            get(async move || Json(list)),
        )
        .route(
            "/repos/jadrens/calibox-panel/releases/latest",
            get(async || Json(json!({ "tag_name": "v99.0.0" }))),
        )
        .route(
            "/jadrens/calibox-core/releases/download/{tag}/{name}",
            get(file),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let service = TowerToHyperService::new(app.clone());
            tokio::spawn(
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service),
            );
        }
    });
    format!("http://{address}")
}

fn version(tag: &str) -> Value {
    json!({ "tag": tag, "edition": "standard" })
}

#[tokio::test]
async fn a_core_is_installed_and_rolled_back() {
    let test = Test::start("a: 1\n").await;
    let cookie = test.login(&test.url(""), PASSWORD).await.unwrap();
    let (status, list) = test
        .send(Method::GET, "/api/versions/list", &cookie, json!({}))
        .await;
    assert_eq!(status, 200);
    assert_eq!(list["panel"], "v99.0.0");
    let tags: Vec<_> = list["cores"].as_array().unwrap().iter().collect();
    assert_eq!(
        (&tags[0]["tag"], &tags[1]["tag"]),
        (&json!("v2"), &json!("v1"))
    );

    let now = test.install(&cookie, "core", version("v2")).await;
    assert_eq!(now["job"]["step"], "done", "{now}");
    assert_eq!(
        (&now["current"], &now["previous"]),
        (&version("v2"), &version("v1"))
    );
    assert_eq!(test.file("calls").matches("restart").count(), 1);
    let (_, state) = test
        .send(Method::GET, "/api/status", &cookie, json!({}))
        .await;
    assert_eq!(state["core"], "calibox-core 2");

    let now = test.install(&cookie, "rollback", json!({})).await;
    assert_eq!(
        (&now["current"], &now["previous"]),
        (&version("v1"), &version("v2"))
    );

    // A stopped core stays stopped.
    fs::write(test.dir.path().join("state"), "inactive").unwrap();
    let now = test.install(&cookie, "core", version("v2")).await;
    assert_eq!(now["current"], version("v2"));
    assert_eq!(test.file("calls").matches("restart").count(), 2);
    let folders = fs::read_dir(test.dir.path().join("dir/core")).unwrap();
    assert_eq!(folders.count(), 4, "two versions and two links");
}

#[tokio::test]
async fn a_bad_core_changes_nothing() {
    let test = Test::start("a: 1\n").await;
    let cookie = test.login(&test.url(""), PASSWORD).await.unwrap();
    for (tag, reason, restarts) in [
        ("v3-picky", "does not accept the present configuration", 0),
        ("v4-fails", "so the old one is back", 2),
        ("v5-foreign", "does not run on this machine", 0),
        ("v6-sum", "checksum", 0),
        ("v7-redirect", "without https", 0),
        ("v8-cut", "broke off", 0),
    ] {
        fs::write(test.dir.path().join("calls"), "").unwrap();
        let now = test.install(&cookie, "core", version(tag)).await;
        assert_eq!(now["job"]["step"], "failed", "{tag}");
        let message = now["job"]["message"].as_str().unwrap();
        assert!(message.contains(reason), "{tag}: {message}");
        assert_eq!(
            (&now["current"], &now["previous"]),
            (&version("v1"), &Value::Null)
        );
        assert_eq!(
            test.file("calls").matches("restart").count(),
            restarts,
            "{tag}"
        );
        assert_eq!(test.file("state").trim(), "active", "{tag}");
        let folders = fs::read_dir(test.dir.path().join("dir/core")).unwrap();
        assert_eq!(folders.count(), 2, "{tag}");
    }
    for (path, body) in [
        ("core", version("../v2")),
        ("panel", json!({ "tag": "v0.0.1" })),
        ("rollback", json!({})),
    ] {
        let path = format!("/api/versions/{path}");
        let (status, _) = test.send(Method::POST, &path, &cookie, body).await;
        assert_eq!(status, 400, "{path}");
    }
}

#[tokio::test]
async fn the_first_core_starts_and_an_interrupted_switch_is_undone() {
    let test = Test::start("a: 1\n").await;
    let cookie = test.login(&test.url(""), PASSWORD).await.unwrap();
    let cores = test.dir.path().join("dir/core");
    fs::remove_file(cores.join("current")).unwrap();
    fs::write(test.dir.path().join("state"), "inactive").unwrap();
    let body = json!({ "content": "a: 1\n" });
    let (status, _) = test
        .send(Method::POST, "/api/config/check", &cookie, body)
        .await;
    assert_eq!(status, 400, "there is no core yet");
    let now = test.install(&cookie, "core", version("v2")).await;
    assert_eq!(
        (&now["job"]["step"], &now["job"]["message"]),
        (&json!("done"), &Value::Null)
    );
    assert_eq!(test.file("state"), "active\n");
    assert!(test.file("calls").contains("enable"));
    assert!(!cores.join("v1.1").exists());

    // The panel ends while a new version starts.
    let good = fs::read_link(cores.join("current")).unwrap();
    std::os::unix::fs::symlink(&good, cores.join("pending")).unwrap();
    fs::create_dir(cores.join("bad")).unwrap();
    fs::write(cores.join("bad/calibox-core"), "").unwrap();
    fs::create_dir(cores.join(".new-x")).unwrap();
    fs::remove_file(cores.join("current")).unwrap();
    std::os::unix::fs::symlink("bad", cores.join("current")).unwrap();
    let settings = Settings::load(&test.dir.path().join("panel.yaml")).unwrap();
    install::recover(&settings).await;
    install::clean(&settings);
    assert_eq!(fs::read_link(cores.join("current")).unwrap(), good);
    assert_eq!(fs::read_dir(&cores).unwrap().count(), 2);
}

#[test]
fn one_installation_at_a_time() {
    let jobs = install::Jobs::default();
    let first = jobs.start("core", "v1").unwrap();
    assert!(matches!(jobs.start("panel", "v2"), Err(Error::Conflict(_))));
    drop(first);
    assert_eq!(jobs.get().unwrap().step, install::Step::Failed);
    let second = jobs.start("core", "v2").unwrap();
    second.finish(Ok(None));
    assert_eq!(jobs.get().unwrap().step, install::Step::Done);
}
