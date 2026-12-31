//! Puts the panel and its services into the system, and replaces the panel with a newer one.

use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};

use crate::{
    core,
    install::{self, Progress, Step},
    releases::{self, Source},
    settings::Settings,
};

const FILES: &[&str] = &["calibox-panel", "LICENSE"];
const SERVICE: &str = "calibox-panel.service";
const UNITS: &str = "/etc/systemd/system";
const LINK: &str = "/usr/local/bin/calibox-panel";
/// First line of the services of the panel.
const MARK: &str = "# Written by calibox-panel setup, which replaces changes.";

fn program(settings: &Settings) -> PathBuf {
    settings.dir.join("panel/calibox-panel")
}

/// Deletes what an interrupted download left.
pub fn clean(settings: &Settings) {
    let dir = settings.dir.join("panel");
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(".new-") {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Why the last update failed, for the pages.
fn error_file(settings: &Settings) -> PathBuf {
    settings.dir.join("panel/update-error")
}

pub fn last_error(settings: &Settings) -> Option<String> {
    fs::read_to_string(error_file(settings)).ok()
}

pub fn has_systemd() -> bool {
    Path::new("/run/systemd/system").exists()
}

pub fn systemctl(args: &[&str]) -> Result<()> {
    let output = Command::new("systemctl").args(args).output()?;
    ensure!(
        output.status.success(),
        "systemctl {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

/// Two programs with one service would fight over it.
pub fn check_system(settings: &Settings) -> Result<()> {
    // SAFETY: it has no conditions.
    ensure!(unsafe { libc::geteuid() } == 0, "run this as root");
    let packaged = ["/usr/lib", "/lib"]
        .map(|lib| {
            Path::new(lib)
                .join("systemd/system")
                .join(&settings.service)
        })
        .into_iter()
        .find(|path| path.exists());
    if let Some(unit) = packaged {
        bail!(
            "{} belongs to a package of the core. The panel installs the core itself, so remove the \
             package calibox-core first. Its configuration in /etc/calibox stays.",
            unit.display()
        );
    }
    for service in [&settings.service, SERVICE] {
        let path = Path::new(UNITS).join(service);
        let ours = !path.exists() || fs::read_to_string(&path)?.starts_with(MARK);
        ensure!(
            ours,
            "{} is not from the panel; move it away first",
            path.display()
        );
    }
    Ok(())
}

/// Installs this program and the services. The panel starts, or restarts, but not the core.
pub fn install(settings: &Settings, path: &Path) -> Result<()> {
    let program = program(settings);
    let dir = program.parent().context("invalid dir")?;
    install::create_dir(&settings.dir)?;
    install::create_dir(dir)?;
    let own = std::env::current_exe()?;
    if fs::canonicalize(&program).ok() != fs::canonicalize(&own).ok() {
        copy(&own, &program)?;
    }

    let config_dir = settings.config.parent().context("invalid config")?;
    let panel_dir = path.parent().context("invalid path of the settings")?;
    let core = settings.core();
    let words = [
        ("@CORE@", core.as_path()),
        ("@CONFIG@", &settings.config),
        ("@PANEL@", &program),
        ("@SETTINGS@", path),
        ("@DIR@", &settings.dir),
        ("@CONFIG_DIR@", config_dir),
        ("@SETTINGS_DIR@", panel_dir),
    ];
    for (name, template) in [
        (
            settings.service.as_str(),
            include_str!("../units/calibox-core.service"),
        ),
        (SERVICE, include_str!("../units/calibox-panel.service")),
    ] {
        let mut unit = format!("{MARK}\n{template}");
        for (word, value) in words {
            let value = value.to_str().filter(|value| plain(value));
            let value = value
                .context("the paths must be absolute and only have letters, digits and ./_-")?;
            unit = unit.replace(word, value);
        }
        let file = Path::new(UNITS).join(name);
        fs::write(&file, unit).with_context(|| format!("cannot write {}", file.display()))?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
    }
    if fs::read_link(LINK).ok().as_deref() != Some(&program) {
        ensure!(
            !Path::new(LINK).exists(),
            "{LINK} is not from the panel; move it away first"
        );
        let _ = fs::remove_file(LINK);
        fs::create_dir_all("/usr/local/bin")?;
        std::os::unix::fs::symlink(&program, LINK)?;
    }
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", SERVICE])?;
    systemctl(&["restart", SERVICE])
}

/// What systemd takes literally.
fn plain(path: &str) -> bool {
    path.starts_with('/')
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "./_-".contains(c))
}

/// Replaces a program at once, also while it runs.
fn copy(from: &Path, to: &Path) -> Result<()> {
    let dir = to.parent().context("invalid path")?;
    let attempt = || -> std::io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        std::io::copy(&mut fs::File::open(from)?, &mut file)?;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
        file.as_file().sync_all()?;
        file.persist(to)?;
        fs::File::open(dir)?.sync_all()
    };
    attempt().with_context(|| format!("cannot write {}", to.display()))
}

fn number(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    let number = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(number)
}

/// Whether a tag like `v0.2.1` is newer than this program.
pub fn newer(tag: &str) -> bool {
    let tag = tag.strip_prefix('v').and_then(number);
    tag > number(env!("CARGO_PKG_VERSION"))
}

/// Downloads the panel `tag` and hands over to `finish`, which survives the end of this program.
pub async fn start(settings: &Settings, path: &Path, tag: &str, progress: &Progress) -> Result<()> {
    let program = program(settings);
    ensure!(
        fs::canonicalize(&program).ok() == fs::canonicalize(std::env::current_exe()?).ok(),
        "this panel was not installed with calibox-panel setup, so it cannot update itself"
    );
    let dir = program.parent().context("invalid dir")?;
    let staged = tempfile::Builder::new().prefix(".new-").tempdir_in(dir)?;
    let package = releases::panel_package(releases::arch()?);
    Source::new(settings)?
        .fetch(
            releases::PANEL,
            tag,
            &package,
            FILES,
            staged.path(),
            |received, total| progress.received(received, total),
        )
        .await?;
    progress.step(Step::Check);
    let new = staged.path().join(FILES[0]);
    let version = core::version(&new).await.unwrap_or_default();
    ensure!(
        Some(version.as_str())
            == tag
                .strip_prefix('v')
                .map(|v| format!("calibox-panel {v}"))
                .as_deref(),
        "the downloaded panel does not run on this machine or has another version"
    );
    fs::rename(&new, dir.join("new"))?;
    // This program does not live to delete it later.
    drop(staged);
    progress.step(Step::Switch);
    let args: [&OsStr; 7] = [
        "--collect".as_ref(),
        "--quiet".as_ref(),
        "--unit=calibox-panel-update".as_ref(),
        program.as_os_str(),
        "finish-update".as_ref(),
        "-c".as_ref(),
        path.as_os_str(),
    ];
    let output = tokio::process::Command::new("systemd-run")
        .args(args)
        .output()
        .await
        .context("cannot run systemd-run")?;
    ensure!(
        output.status.success(),
        "systemd-run failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    // It restarts this program.
    tokio::time::sleep(Duration::from_secs(120)).await;
    bail!("the update did not finish; see journalctl -u calibox-panel-update")
}

/// Runs as a service of its own: replaces the panel, and goes back if the new one does not start.
pub fn finish(settings: &Settings) -> Result<()> {
    let program = program(settings);
    let dir = program.parent().context("invalid dir")?;
    let old = dir.join("old");
    copy(&program, &old)?;
    fs::rename(dir.join("new"), &program)?;
    let running = systemctl(&["restart", SERVICE]).and_then(|()| {
        std::thread::sleep(Duration::from_secs(3));
        systemctl(&["is-active", SERVICE])
    });
    let _ = fs::remove_file(error_file(settings));
    let Err(error) = running else {
        println!("the new panel runs");
        return Ok(());
    };
    copy(&old, &program)?;
    fs::write(
        error_file(settings),
        "The new panel did not start, so the old one is back. See journalctl -u calibox-panel.",
    )?;
    let _ = systemctl(&["reset-failed", SERVICE]);
    systemctl(&["restart", SERVICE])?;
    Err(error.context("the new panel did not start; the old one is back"))
}

/// Tells systemd that the panel answers now.
pub fn ready() {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixDatagram},
    };
    let Some(name) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let send = || -> std::io::Result<()> {
        let address = match name.to_string_lossy().strip_prefix('@') {
            Some(name) => SocketAddr::from_abstract_name(name)?,
            None => SocketAddr::from_pathname(&name)?,
        };
        UnixDatagram::unbound()?.send_to_addr(b"READY=1", &address)?;
        Ok(())
    };
    if let Err(error) = send() {
        eprintln!("cannot notify systemd: {error}");
    }
}

/// The folder of the settings, which only root may read.
pub fn create_private_dir(path: &Path) -> Result<()> {
    if !path.exists() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .with_context(|| format!("cannot create {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_panels_are_offered() {
        for tag in ["v99.0.0", "v0.99.0"] {
            assert!(newer(tag), "{tag}");
        }
        let own = concat!("v", env!("CARGO_PKG_VERSION"));
        for tag in [own, "v0.1.4", "99.0.0", "v99.0", "v99.0.0.0", "v99.0.0-rc1"] {
            assert!(!newer(tag), "{tag}");
        }
    }

    #[test]
    fn a_program_is_replaced_while_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("program");
        copy(Path::new("/bin/sleep"), &path).unwrap();
        let mut child = Command::new(&path).arg("5").spawn().unwrap();
        copy(Path::new("/bin/true"), &path).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(Command::new(&path).status().unwrap().success());
        assert!(!plain("/opt/a b") && !plain("opt") && !plain("/opt/%i") && plain("/opt/a-1"));
    }
}
