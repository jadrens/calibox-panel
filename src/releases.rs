//! Finds, downloads, verifies and unpacks releases on GitHub.

use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Component, Path},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response, StatusCode, Url, redirect};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::settings::Settings;

pub const CORE: &str = "calibox-core";
pub const PANEL: &str = "calibox-panel";
const OWNER: &str = "jadrens";
const SUMS: &str = "SHA256SUMS";

const MAX_LIST: u64 = 16 << 20;
const MAX_SUMS: u64 = 64 << 10;
const MAX_ARCHIVE: u64 = 256 << 20;
const MAX_UNPACKED: u64 = 1 << 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edition {
    Standard,
    /// With tsubasa, whose license does not allow commercial use.
    Noncommercial,
}

impl Edition {
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Standard => "",
            Self::Noncommercial => "-noncommercial",
        }
    }
}

/// How releases call this processor. Their programs are static, so the C library does not matter.
pub fn arch() -> Result<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("x86_64"),
        "aarch64" => Ok("arm64"),
        other => bail!("there are no releases for {other}"),
    }
}

/// The name of an archive of the core, and of the folder in it.
pub fn core_package(tag: &str, edition: Edition, arch: &str) -> String {
    format!("{CORE}-{tag}-linux-{arch}{}", edition.suffix())
}

pub fn panel_package(arch: &str) -> String {
    format!("{PANEL}-linux-{arch}")
}

/// Tags become a part of addresses and file names.
pub fn valid_tag(tag: &str) -> bool {
    tag.len() <= 64
        && tag.starts_with(|c: char| c.is_ascii_alphanumeric())
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

#[derive(Deserialize)]
struct Listed {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
}

/// A core that this machine can run.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Release {
    pub tag: String,
    pub prerelease: bool,
    pub published: String,
    /// Bytes to download.
    pub standard: Option<u64>,
    pub noncommercial: Option<u64>,
}

/// Keeps the releases that have checksums and a package for `arch`, the newest first.
fn suitable(listed: Vec<Listed>, arch: &str) -> Vec<Release> {
    let mut releases: Vec<_> = listed
        .into_iter()
        .filter(|release| !release.draft && valid_tag(&release.tag_name))
        .filter(|release| release.assets.iter().any(|asset| asset.name == SUMS))
        .filter_map(|release| {
            let size = |edition| {
                let name = core_package(&release.tag_name, edition, arch) + ".tar.gz";
                let asset = release.assets.iter().find(|asset| asset.name == name)?;
                Some(asset.size)
            };
            let (standard, noncommercial) = (size(Edition::Standard), size(Edition::Noncommercial));
            (standard.is_some() || noncommercial.is_some()).then(|| Release {
                standard,
                noncommercial,
                prerelease: release.prerelease,
                published: release.published_at.clone().unwrap_or_default(),
                tag: release.tag_name.clone(),
            })
        })
        .collect();
    // RFC 3339 in UTC sorts as text.
    releases.sort_by(|a, b| b.published.cmp(&a.published));
    releases
}

/// Whether programs may come from this address.
pub fn secure(url: &Url) -> bool {
    url.scheme() == "https" || cfg!(test) && url.host_str() == Some("127.0.0.1")
}

pub struct Source {
    client: Client,
    api: String,
    files: String,
    mirror: Option<String>,
}

impl Source {
    pub fn new(settings: &Settings) -> Result<Self> {
        let redirects = redirect::Policy::custom(|attempt| {
            if !secure(attempt.url()) {
                attempt.error("the server redirects to an address without https")
            } else if attempt.previous().len() > 5 {
                attempt.error("the server redirects too often")
            } else {
                attempt.follow()
            }
        });
        let mut client = Client::builder()
            .user_agent(PANEL)
            .redirect(redirects)
            .connect_timeout(Duration::from_secs(15))
            // Between two pieces of data.
            .read_timeout(Duration::from_secs(30));
        if let Some(proxy) = &settings.proxy {
            client = client.proxy(reqwest::Proxy::all(proxy).context("invalid proxy")?);
        }
        #[allow(unused_mut)]
        let mut source = Self {
            client: client.build()?,
            api: "https://api.github.com".into(),
            files: "https://github.com".into(),
            mirror: settings.mirror.clone(),
        };
        #[cfg(test)]
        if let Some(github) = &settings.github {
            source.api.clone_from(github);
            source.files.clone_from(github);
        }
        Ok(source)
    }

    async fn get(&self, url: &str) -> Result<Response> {
        let url = Url::parse(url).context("invalid address")?;
        ensure!(secure(&url), "{url} is not an https address");
        let host = url.host_str().unwrap_or_default().to_owned();
        self.client
            .get(url)
            .send()
            .await
            // The address may be long and signed.
            .map_err(reqwest::Error::without_url)
            .with_context(|| format!("cannot reach {host}"))
    }

    async fn list(&self, path: &str) -> Result<Option<Vec<u8>>> {
        let url = format!("{}/repos/{OWNER}/{path}", self.api);
        let response = self.get(&url).await?;
        match response.status() {
            StatusCode::OK => Ok(Some(body(response, MAX_LIST).await?)),
            StatusCode::NOT_FOUND => Ok(None),
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
                bail!("GitHub refuses more requests from this address for now; try again later")
            }
            status => bail!("GitHub answers {status}"),
        }
    }

    pub async fn cores(&self) -> Result<Vec<Release>> {
        let list = self
            .list(&format!("{CORE}/releases?per_page=50"))
            .await?
            .context("GitHub does not show the releases of calibox-core")?;
        let list = serde_json::from_slice(&list).context("cannot read the list of releases")?;
        Ok(suitable(list, arch()?))
    }

    /// The tag of the newest panel, if there is a release at all.
    pub async fn panel(&self) -> Result<Option<String>> {
        let Some(latest) = self.list(&format!("{PANEL}/releases/latest")).await? else {
            return Ok(None);
        };
        let latest: Listed =
            serde_json::from_slice(&latest).context("cannot read the newest release")?;
        Ok(valid_tag(&latest.tag_name).then_some(latest.tag_name))
    }

    /// Downloads a package, verifies it, and only then unpacks the `wanted` files into `dir`.
    pub async fn fetch(
        &self,
        repo: &str,
        tag: &str,
        package: &str,
        wanted: &'static [&'static str],
        dir: &Path,
        progress: impl Fn(u64, u64),
    ) -> Result<()> {
        ensure!(valid_tag(tag), "invalid tag");
        let base = format!("{}/{OWNER}/{repo}/releases/download/{tag}", self.files);
        let sums = self.get(&format!("{base}/{SUMS}")).await?;
        ensure!(
            sums.status().is_success(),
            "cannot download {SUMS} of {tag}: {}",
            sums.status()
        );
        let sums = String::from_utf8(body(sums, MAX_SUMS).await?)
            .with_context(|| format!("{SUMS} is not text"))?;
        let name = format!("{package}.tar.gz");
        let expected = checksum(&sums, &name)?;

        let url = format!("{base}/{name}");
        let url = match &self.mirror {
            Some(mirror) => format!("{}/{url}", mirror.trim_end_matches('/')),
            None => url,
        };
        let mut file = tempfile::tempfile_in(dir)?;
        let mut response = self.get(&url).await?;
        ensure!(
            response.status().is_success(),
            "cannot download {name}: {}",
            response.status()
        );
        let total = response.content_length().unwrap_or(0);
        ensure!(total <= MAX_ARCHIVE, "{name} is too large");
        let (mut hash, mut received) = (Sha256::new(), 0);
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)
            .with_context(|| format!("the download of {name} broke off"))?
        {
            received += chunk.len() as u64;
            ensure!(received <= MAX_ARCHIVE, "{name} is too large");
            hash.update(&chunk);
            file.write_all(&chunk).context("cannot save the download")?;
            progress(received, total);
        }
        ensure!(
            hash.finalize()[..] == expected,
            "the checksum of {name} is wrong, so nothing was installed"
        );

        let (package, dir) = (package.to_owned(), dir.to_owned());
        tokio::task::spawn_blocking(move || {
            file.rewind()?;
            unpack(file, &package, wanted, &dir)
        })
        .await?
        .with_context(|| format!("cannot unpack {name}"))
    }
}

async fn body(mut response: Response, limit: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the download broke off")?
    {
        data.extend_from_slice(&chunk);
        ensure!(data.len() as u64 <= limit, "the answer is too large");
    }
    Ok(data)
}

/// Finds a file in the output of `sha256sum`.
fn checksum(sums: &str, name: &str) -> Result<[u8; 32]> {
    let mut lines = sums.lines().filter_map(|line| {
        let (sum, file) = line.split_once(' ')?;
        (file.strip_prefix([' ', '*'])? == name).then_some(sum)
    });
    let sum = lines
        .next()
        .with_context(|| format!("{SUMS} does not contain {name}"))?;
    ensure!(lines.next().is_none(), "{SUMS} contains {name} twice");
    ensure!(
        sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()),
        "{SUMS} has an invalid checksum for {name}"
    );
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&sum[2 * i..2 * i + 2], 16)?;
    }
    Ok(bytes)
}

/// Writes the `wanted` files of the folder `package`. Nothing in the archive chooses a path, a mode
/// or an owner. The first of the files must exist.
fn unpack(archive: impl Read, package: &str, wanted: &[&str], dir: &Path) -> Result<()> {
    let data = flate2::read::GzDecoder::new(archive).take(MAX_UNPACKED);
    let mut archive = tar::Archive::new(data);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        ensure!(
            path.components().all(|c| matches!(c, Component::Normal(_))),
            "{} leads out of the archive",
            path.display()
        );
        let Some(&name) = wanted
            .iter()
            .find(|name| path == Path::new(package).join(name))
        else {
            continue;
        };
        ensure!(
            entry.header().entry_type().is_file(),
            "{name} is not a regular file"
        );
        // The other files are licenses.
        let program = name.starts_with("calibox");
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(if program { 0o755 } else { 0o644 })
            .open(dir.join(name))
            .with_context(|| format!("cannot write {name}"))?;
        let size = entry.size();
        ensure!(
            io::copy(&mut entry, &mut file)? == size,
            "{name} is cut off"
        );
        // The service gives new files no rights for others.
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(if program {
            0o755
        } else {
            0o644
        }))?;
        file.sync_all()?;
    }
    ensure!(dir.join(wanted[0]).exists(), "it has no {}", wanted[0]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;

    #[test]
    fn only_releases_for_this_machine_are_offered() {
        let release = |tag: &str, month: u32, names: &[&str]| {
            let assets: Vec<_> = names
                .iter()
                .map(|name| json!({ "name": name, "size": 7 }))
                .collect();
            json!({ "tag_name": tag, "published_at": format!("2026-{month:02}-01T00:00:00Z"), "assets": assets })
        };
        let arm = |tag: &str, end: &str| format!("calibox-core-{tag}-linux-arm64{end}.tar.gz");
        let mut draft = release("v5", 5, &[SUMS, &arm("v5", "")]);
        draft["draft"] = true.into();
        let list = json!([
            release("v1", 1, &[SUMS, &arm("v1", "")]),
            release(
                "v2",
                2,
                &[SUMS, &arm("v2", ""), &arm("v2", "-noncommercial")]
            ),
            // Without checksums, for another machine, with a strange name, and a draft.
            release("v3", 3, &[&arm("v3", "")]),
            release("v4", 4, &[SUMS, "calibox-core-v4-linux-x86_64.tar.gz"]),
            release("../v6", 6, &[SUMS, &arm("../v6", "")]),
            draft,
        ]);
        let found = suitable(serde_json::from_value(list).unwrap(), "arm64");
        let found: Vec<_> = found
            .iter()
            .map(|r| (r.tag.as_str(), r.standard, r.noncommercial))
            .collect();
        assert_eq!(found, [("v2", Some(7), Some(7)), ("v1", Some(7), None)]);
    }

    #[test]
    fn checksums_must_be_exact() {
        let sum = "ab".repeat(32);
        let sums = format!("{sum}  a.tar.gz\n{sum} *b.tar.gz\n12  c.tar.gz\n{sum}  d\n{sum}  d\n");
        assert_eq!(checksum(&sums, "a.tar.gz").unwrap(), [0xab; 32]);
        assert_eq!(checksum(&sums, "b.tar.gz").unwrap(), [0xab; 32]);
        for name in ["tar.gz", "c.tar.gz", "d", "e.tar.gz"] {
            assert!(checksum(&sums, name).is_err(), "{name}");
        }
    }

    type Entry<'a> = (&'a str, tar::EntryType, &'a [u8]);

    fn archive(entries: &[Entry]) -> Vec<u8> {
        let data = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut builder = tar::Builder::new(data);
        for (path, kind, data) in entries {
            let mut header = tar::Header::new_gnu();
            // `set_path` refuses the bad ones.
            header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_entry_type(*kind);
            header.set_mode(0o4777);
            header.set_size(data.len() as u64);
            if *kind == tar::EntryType::Symlink {
                header.set_link_name("/etc/passwd").unwrap();
            }
            header.set_cksum();
            builder.append(&header, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn an_archive_only_fills_known_files() {
        use std::os::unix::fs::PermissionsExt;

        use tar::EntryType::{Directory, Regular, Symlink};
        let wanted = &["calibox-core", "LICENSE"];
        let run = |data: &[u8]| {
            let dir = tempfile::tempdir().unwrap();
            let result = unpack(data, "p", wanted, dir.path());
            (dir, result)
        };
        let (dir, result) = run(&archive(&[
            ("p/", Directory, b""),
            ("p/calibox-core", Regular, b"program"),
            ("p/LICENSE", Regular, b"text"),
            ("p/other", Regular, b"x"),
            ("p/deep/calibox-core", Regular, b"x"),
        ]));
        result.unwrap();
        let mode = |name: &str| {
            let meta = fs::metadata(dir.path().join(name)).unwrap();
            meta.permissions().mode() & 0o7777
        };
        assert_eq!(fs::read(dir.path().join(wanted[0])).unwrap(), b"program");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        assert_eq!((mode("calibox-core"), mode("LICENSE")), (0o755, 0o644));

        let bad: [&[Entry]; 5] = [
            &[("p/../../calibox-core", Regular, b"x")],
            &[("/calibox-core", Regular, b"x")],
            &[("p/calibox-core", Symlink, b"")],
            &[
                ("p/calibox-core", Regular, b"x"),
                ("p/calibox-core", Regular, b"y"),
            ],
            &[("p/LICENSE", Regular, b"x")],
        ];
        for entries in bad {
            assert!(run(&archive(entries)).1.is_err(), "{}", entries[0].0);
        }
        let noise: Vec<u8> = (0..100_000_u32)
            .map(|i| (i.wrapping_mul(i) >> 7) as u8)
            .collect();
        let whole = archive(&[("p/calibox-core", Regular, &noise)]);
        run(&whole).1.unwrap();
        assert!(run(&whole[..whole.len() / 2]).1.is_err());
    }
}
