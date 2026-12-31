//! Installs cores side by side, and switches between them.
//!
//! ```text
//! <dir>/core/<version>/   program, licenses and `release.json`
//! <dir>/core/current   -> the version that the service runs
//! <dir>/core/previous  -> the version before it
//! <dir>/core/pending   -> where to go back to if a switch is interrupted
//! ```

use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    core::{self, Action},
    error::Error,
    releases::{self, Edition, Source},
    settings::Settings,
};

const CURRENT: &str = "current";
const PREVIOUS: &str = "previous";
const PENDING: &str = "pending";
const INFO: &str = "release.json";
const FILES: &[&str] = &[
    "calibox-core",
    "calibox-cronet-helper",
    "LICENSE",
    "NOTICE",
    "LICENSE-tsubasa",
];
/// A core that stops soon after it said that it is ready does not count as started.
const SETTLE: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 3000 });

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Info {
    pub tag: String,
    pub edition: Edition,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Download,
    Check,
    Switch,
    Done,
    Failed,
}

/// What the panel installs now, or installed last.
#[derive(Clone, Debug, Serialize)]
pub struct Job {
    /// `core` or `panel`.
    pub what: &'static str,
    pub tag: String,
    pub step: Step,
    pub received: u64,
    pub total: u64,
    pub message: Option<String>,
}

/// Allows one installation at a time.
#[derive(Clone, Default)]
pub struct Jobs(Arc<Mutex<Option<Job>>>);

impl Jobs {
    pub fn get(&self) -> Option<Job> {
        self.0.lock().unwrap().clone()
    }

    pub fn start(&self, what: &'static str, tag: &str) -> Result<Progress, Error> {
        let mut job = self.0.lock().unwrap();
        if let Some(job) = &*job
            && !matches!(job.step, Step::Done | Step::Failed)
        {
            return Err(Error::Conflict("another installation is running".into()));
        }
        *job = Some(Job {
            what,
            tag: tag.to_owned(),
            step: Step::Download,
            received: 0,
            total: 0,
            message: None,
        });
        Ok(Progress(self.clone()))
    }
}

pub struct Progress(Jobs);

impl Progress {
    fn change(&self, change: impl FnOnce(&mut Job)) {
        if let Some(job) = &mut *self.0.0.lock().unwrap() {
            change(job);
        }
    }

    pub fn step(&self, step: Step) {
        self.change(|job| job.step = step);
    }

    pub fn received(&self, received: u64, total: u64) {
        self.change(|job| (job.received, job.total) = (received, total));
    }

    pub fn finish(self, result: Result<Option<String>, Error>) {
        self.change(|job| {
            (job.step, job.message) = match result {
                Ok(note) => (Step::Done, note),
                Err(error) => (Step::Failed, Some(error.message())),
            }
        });
    }
}

impl Drop for Progress {
    /// Otherwise a crash would refuse all further installations.
    fn drop(&mut self) {
        self.change(|job| {
            if !matches!(job.step, Step::Done | Step::Failed) {
                (job.step, job.message) = (Step::Failed, Some("interrupted".into()));
            }
        });
    }
}

pub struct Cores {
    dir: PathBuf,
}

impl Cores {
    pub fn new(settings: &Settings) -> Self {
        Self {
            dir: settings.dir.join("core"),
        }
    }

    /// The name of the folder behind a link.
    fn target(&self, link: &str) -> Option<String> {
        let target = fs::read_link(self.dir.join(link)).ok()?;
        let name = target.to_str()?;
        (!name.contains('/') && self.dir.join(name).join(FILES[0]).is_file())
            .then(|| name.to_owned())
    }

    fn info(&self, link: &str) -> Option<Info> {
        let text = fs::read(self.dir.join(self.target(link)?).join(INFO)).ok()?;
        serde_json::from_slice(&text).ok()
    }

    pub fn current(&self) -> Option<Info> {
        self.info(CURRENT)
    }

    pub fn previous(&self) -> Option<Info> {
        self.info(PREVIOUS)
    }

    /// Replaces a link at once.
    fn point(&self, link: &str, name: &str) -> Result<()> {
        let new = self.dir.join(".link");
        let attempt = || -> io::Result<()> {
            remove(&new)?;
            symlink(name, &new)?;
            fs::rename(&new, self.dir.join(link))?;
            fs::File::open(&self.dir)?.sync_all()
        };
        attempt().with_context(|| format!("cannot switch the version in {}", self.dir.display()))
    }

    /// Deletes everything that no link needs, such as interrupted downloads.
    fn prune(&self) {
        let keep: Vec<_> = [CURRENT, PREVIOUS, PENDING]
            .iter()
            .filter_map(|link| self.target(link))
            .collect();
        for entry in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            if entry.path().is_symlink() || keep.iter().any(|keep| **keep == *name) {
                continue;
            }
            if let Err(error) = fs::remove_dir_all(entry.path()) {
                eprintln!("cannot delete {}: {error}", entry.path().display());
            }
        }
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Folders that the core and its user may enter.
pub fn create_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
        .and_then(|()| fs::set_permissions(path, fs::Permissions::from_mode(0o755)))
        .with_context(|| format!("cannot create {}", path.display()))
}

fn internal(error: anyhow::Error) -> Error {
    Error::Internal(format!("{error:#}"))
}

/// Downloads a core into a folder of its own and returns the name of the folder.
pub async fn download(
    settings: &Settings,
    tag: &str,
    edition: Edition,
    progress: &Progress,
) -> Result<String> {
    let cores = Cores::new(settings);
    create_dir(&cores.dir)?;
    let staged = tempfile::Builder::new()
        .prefix(".new-")
        .tempdir_in(&cores.dir)?;
    let package = releases::core_package(tag, edition, releases::arch()?);
    Source::new(settings)?
        .fetch(
            releases::CORE,
            tag,
            &package,
            FILES,
            staged.path(),
            |received, total| progress.received(received, total),
        )
        .await?;
    progress.step(Step::Check);
    let info = Info {
        tag: tag.to_owned(),
        edition,
    };
    let info_file = staged.path().join(INFO);
    fs::write(&info_file, serde_json::to_vec(&info)?)?;
    for (path, mode) in [(info_file.as_path(), 0o644), (staged.path(), 0o755)] {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    ensure!(
        core::version(&staged.path().join(FILES[0])).await.is_some(),
        "the downloaded core does not run on this machine"
    );
    let random = staged.path().file_name().and_then(|name| name.to_str());
    let random = random.unwrap_or_default().trim_start_matches(".new-");
    // A version can be installed again while it runs, so the name of the folder is never the same.
    let name = format!("{tag}{}.{random}", edition.suffix());
    let staged = staged.keep();
    fs::rename(&staged, cores.dir.join(&name)).context("cannot install the core")?;
    Ok(name)
}

/// Runs another version from now on. If the core ran before and the new one does not start, the old
/// one comes back. Returns what the user should know.
pub async fn switch(settings: &Settings, new: &str) -> Result<Option<String>, Error> {
    let cores = Cores::new(settings);
    let result = change(settings, &cores, new).await;
    cores.prune();
    result
}

async fn change(settings: &Settings, cores: &Cores, new: &str) -> Result<Option<String>, Error> {
    let old = cores.target(CURRENT);
    let accepted = if settings.config.exists() {
        let program = cores.dir.join(new).join(FILES[0]);
        core::check_file(&program, &settings.config).await
    } else {
        Err(Error::BadRequest("there is no configuration yet".into()))
    };
    let Some(old) = old else {
        cores.point(CURRENT, new).map_err(internal)?;
        core::control(settings, Action::Enable).await?;
        let started = match accepted {
            Ok(()) => core::control(settings, Action::Restart).await,
            refused => refused,
        };
        return Ok(started.err().map(|error| {
            format!(
                "The core is installed, but not running: {}",
                error.message()
            )
        }));
    };
    accepted.map_err(|error| {
        Error::BadRequest(format!(
            "This version does not accept the present configuration, so nothing changed.\n{}",
            error.message()
        ))
    })?;
    let state = core::service(settings).await?.state;
    if matches!(state.as_str(), "inactive" | "failed") {
        cores.point(CURRENT, new).map_err(internal)?;
        cores.point(PREVIOUS, &old).map_err(internal)?;
        return Ok(None);
    }

    cores.point(PENDING, &old).map_err(internal)?;
    let started = match cores.point(CURRENT, new) {
        Ok(()) => start(settings).await,
        Err(error) => Err(internal(error)),
    };
    let Err(error) = started else {
        cores.point(PREVIOUS, &old).map_err(internal)?;
        remove(&cores.dir.join(PENDING)).map_err(|error| internal(error.into()))?;
        return Ok(None);
    };
    let reason = error.message();
    Err(Error::Internal(match go_back(settings, cores).await {
        Ok(()) => format!("This version did not start, so the old one is back.\n{reason}"),
        Err(error) => format!(
            "This version did not start. The old one is back, but does not start either: {}\n{reason}",
            error.message()
        ),
    }))
}

async fn start(settings: &Settings) -> Result<(), Error> {
    core::control(settings, Action::Restart).await?;
    tokio::time::sleep(SETTLE).await;
    let state = core::service(settings).await?.state;
    if state == "active" {
        return Ok(());
    }
    Err(Error::Internal(format!(
        "the core stopped again soon after its start ({state}); its log tells why"
    )))
}

/// Restores the version that ran before a switch.
async fn go_back(settings: &Settings, cores: &Cores) -> Result<(), Error> {
    if let Some(old) = cores.target(PENDING) {
        cores.point(CURRENT, &old).map_err(internal)?;
    }
    let started = core::control(settings, Action::Restart).await;
    remove(&cores.dir.join(PENDING)).map_err(|error| internal(error.into()))?;
    started
}

/// Deletes what an interrupted installation left. No other one may run.
pub fn clean(settings: &Settings) {
    Cores::new(settings).prune();
}

/// Goes back if the panel was stopped before it knew whether a new version starts.
pub async fn recover(settings: &Settings) {
    let cores = Cores::new(settings);
    if cores.dir.join(PENDING).is_symlink() {
        eprintln!("a switch of the core was interrupted; going back to the version before it");
        if let Err(error) = go_back(settings, &cores).await {
            eprintln!("the core does not start: {}", error.message());
        }
    }
}

/// The folder of the previous version.
pub fn previous(settings: &Settings) -> Result<(String, Info), Error> {
    let cores = Cores::new(settings);
    cores
        .target(PREVIOUS)
        .zip(cores.previous())
        .ok_or_else(|| Error::BadRequest("there is no previous version".into()))
}
