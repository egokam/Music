//! Updates from the releases on GitHub.
//!
//! The app asks for the latest release and, when it is newer than itself, offers to
//! install it now or later. On Windows the program replaces its own file: the new
//! one is downloaded beside it, checked against the digest GitHub gives, and put in
//! its place. Elsewhere the matching installer download is opened.
//!
//! Only the program file is touched. Settings, database, session and downloads are
//! in other folders and stay as they are.
//!
//! The releases have to be public: the app carries no token of GitHub.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::lang::{fill, tr};
use crate::{App, Message, Task};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// How long "later" lasts.
const LATER: Duration = Duration::from_secs(24 * 60 * 60);
/// How often a window left open asks again.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// What "later" wrote, in the data folder.
const FILE: &str = "update.json";
/// No program of this app is this large.
const LARGEST: u64 = 300 * 1024 * 1024;
/// Releases from this branch are distinct from the repository's mobile releases.
const DESKTOP_BRANCH: &str = "PcVersion";

/// Set once the new program is in place: the one to start when this one closes.
static RESTART: parking_lot::Mutex<Option<PathBuf>> = parking_lot::Mutex::new(None);

/// A release newer than this program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// Its page on GitHub.
    pub page: String,
    /// The package for this OS, architecture, and install format, when available.
    download_url: Option<String>,
    /// The program for this computer, when it can replace itself.
    asset: Option<Asset>,
}

impl Release {
    pub(crate) fn installs_itself(&self) -> bool {
        self.asset.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Asset {
    url: String,
    sha256: String,
    size: u64,
}

#[derive(Debug, Clone)]
pub enum UpdateMessage {
    /// `asked` from the settings: the answer is shown even when it is "no".
    Check {
        asked: bool,
    },
    Checked {
        asked: bool,
        result: Result<Option<Release>, String>,
    },
    Later,
    Install,
    Cancel,
    Progress(u8),
    Downloaded(Result<(), String>),
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) enum Status {
    #[default]
    Unknown,
    Checking,
    Latest,
    Available(Release),
    Downloading(Release, u8),
    /// The new program is in place and the window has to close.
    Ready,
    Failed(String),
}

#[derive(Default)]
pub(crate) struct Updater {
    pub status: Status,
    /// Whether the question is on screen.
    pub asking: bool,
    checked: Option<Instant>,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Postponed {
    version: String,
    until: u64,
}

/// Whether `latest` is a later version than `current`.
fn newer(latest: &str, current: &str) -> bool {
    matches!(
        (version_parts(latest), version_parts(current)),
        (Some(a), Some(b)) if a > b
    )
}

fn version_parts(text: &str) -> Option<[u64; 3]> {
    let text = text.trim().trim_start_matches('v');
    let text = text.split(['-', '+']).next()?;
    let mut numbers = text.split('.').map(|part| part.parse::<u64>().ok());
    let out = [
        numbers.next()??,
        numbers.next().unwrap_or(Some(0))?,
        numbers.next().unwrap_or(Some(0))?,
    ];
    numbers.next().is_none().then_some(out)
}

/// The release asset that matches this OS, architecture, and install format.
fn asset_name(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => Some("apple-music-rust-windows-x64.exe"),
        ("windows", "aarch64") => Some("apple-music-rust-windows-arm64.exe"),
        ("macos", "x86_64") => Some("apple-music-rust-macos-x64.dmg"),
        ("macos", "aarch64") => Some("apple-music-rust-macos-arm64.dmg"),
        ("linux", "x86_64") => linux_asset_name("x64"),
        ("linux", "aarch64") => linux_asset_name("arm64"),
        _ => None,
    }
}

/// Linux releases offer packages by distro family and install type. A portable
/// binary outside a system install uses the tarball as its matching download.
fn linux_asset_name(arch: &str) -> Option<&'static str> {
    if std::env::var_os("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists() {
        return match arch {
            "x64" => Some("apple-music-rust-linux-x64.flatpak"),
            "arm64" => Some("apple-music-rust-linux-arm64.flatpak"),
            _ => None,
        };
    }
    if std::env::var_os("APPIMAGE").is_some() {
        return match arch {
            "x64" => Some("apple-music-rust-linux-x64.AppImage"),
            "arm64" => Some("apple-music-rust-linux-arm64.AppImage"),
            _ => None,
        };
    }

    let system_install = std::env::current_exe().is_ok_and(|path| {
        path.starts_with("/usr/bin")
            || path.starts_with("/usr/local/bin")
            || path.starts_with("/opt")
    });
    if !system_install {
        return match arch {
            "x64" => Some("apple-music-rust-linux-x64.tar.gz"),
            "arm64" => Some("apple-music-rust-linux-arm64.tar.gz"),
            _ => None,
        };
    }

    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let mut ids = Vec::new();
    for line in release.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key == "ID" || key == "ID_LIKE" {
            ids.extend(
                value
                    .trim_matches(|character| character == '\'' || character == '"')
                    .split_whitespace()
                    .map(str::to_ascii_lowercase),
            );
        }
    }
    let has = |family: &[&str]| ids.iter().any(|id| family.contains(&id.as_str()));
    let format = if has(&["arch", "garuda", "manjaro", "endeavouros", "cachyos"]) {
        "arch"
    } else if has(&["debian", "ubuntu", "linuxmint", "pop", "raspbian"]) {
        "deb"
    } else if has(&["fedora", "rhel", "centos", "opensuse", "suse"]) {
        "rpm"
    } else {
        "tar"
    };

    match (format, arch) {
        ("arch", "x64") => Some("apple-music-rust-linux-x64.pkg.tar.zst"),
        ("deb", "x64") => Some("apple-music-rust-linux-x64.deb"),
        ("rpm", "x64") => Some("apple-music-rust-linux-x64.rpm"),
        ("tar", "x64") => Some("apple-music-rust-linux-x64.tar.gz"),
        ("arch", "arm64") => Some("apple-music-rust-linux-arm64.tar.gz"),
        ("deb", "arm64") => Some("apple-music-rust-linux-arm64.deb"),
        ("rpm", "arm64") => Some("apple-music-rust-linux-arm64.rpm"),
        ("tar", "arm64") => Some("apple-music-rust-linux-arm64.tar.gz"),
        _ => None,
    }
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    target_commitish: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ReleaseFeed {
    List(Vec<ReleaseJson>),
    Single(ReleaseJson),
}

#[derive(Deserialize)]
struct AssetJson {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

/// Reads GitHub's answer. `None` when there is nothing newer to offer.
fn read_release(
    body: &[u8],
    current: &str,
    wanted: Option<&str>,
) -> Result<Option<Release>, String> {
    let releases = match serde_json::from_slice(body).map_err(|e| e.to_string())? {
        ReleaseFeed::List(releases) => releases,
        ReleaseFeed::Single(release) => vec![release],
    };
    let Some(release) = releases
        .into_iter()
        .filter(|release| !release.prerelease && is_desktop_release(release))
        .filter(|release| version_parts(&release.tag_name).is_some())
        .reduce(|best, candidate| {
            if newer(&candidate.tag_name, &best.tag_name) {
                candidate
            } else {
                best
            }
        })
    else {
        return Ok(None);
    };
    if !newer(&release.tag_name, current) {
        return Ok(None);
    }
    let (download_url, asset) = match wanted {
        None => (None, None),
        // A release still being filled has no program for this computer yet.
        Some(wanted) => {
            let Some(found) = release.assets.into_iter().find(|a| a.name == wanted) else {
                return Ok(None);
            };
            let download_url = Some(found.browser_download_url.clone());
            // Only the standalone Windows binary can replace itself. All other
            // platforms open their matching package download in the browser.
            let asset = wanted
                .ends_with(".exe")
                .then(|| {
                    found
                        .digest
                        .as_deref()
                        .and_then(|d| d.strip_prefix("sha256:"))
                        .filter(|_| found.size <= LARGEST)
                        .map(|sha256| Asset {
                            url: found.browser_download_url.clone(),
                            sha256: sha256.to_ascii_lowercase(),
                            size: found.size,
                        })
                })
                .flatten();
            (download_url, asset)
        }
    };
    Ok(Some(Release {
        version: release.tag_name.trim_start_matches('v').to_string(),
        page: release.html_url,
        download_url,
        asset,
    }))
}

fn is_desktop_release(release: &ReleaseJson) -> bool {
    release
        .target_commitish
        .eq_ignore_ascii_case(DESKTOP_BRANCH)
        || release.assets.iter().any(|asset| {
            matches!(
                asset.name.as_str(),
                "apple-music-rust-windows-x64.exe" | "apple-music-rust-windows-arm64.exe"
            )
        })
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("apple-music-rust/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .https_only(true)
        .build()
        .map_err(|e| e.to_string())
}

/// Where releases are asked for. The repository also has mobile releases, so the
/// feed is filtered to PcVersion releases below. A runtime override is useful for
/// a private development build with a GitHub-compatible release endpoint.
fn latest_url() -> Result<String, String> {
    if let Ok(url) = std::env::var("AM_UPDATE_URL") {
        let url = url.trim();
        if !url.starts_with("https://") {
            return Err("AM_UPDATE_URL must use HTTPS".to_string());
        }
        return Ok(url.to_string());
    }
    let repository = env!("CARGO_PKG_REPOSITORY")
        .trim_start_matches("https://github.com/")
        .trim_end_matches('/');
    Ok(format!(
        "https://api.github.com/repos/{repository}/releases?per_page=100"
    ))
}

async fn check() -> Result<Option<Release>, String> {
    let response = client()?
        .get(latest_url()?)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    // Also what a private repository answers to someone without a token.
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(tr("no public release was found").to_string());
    }
    let response = response.error_for_status().map_err(|e| e.to_string())?;
    let body = response.bytes().await.map_err(|e| e.to_string())?;
    let wanted = asset_name(std::env::consts::OS, std::env::consts::ARCH);
    read_release(&body, VERSION, wanted)
}

/// `program` with `.ending` after its whole name.
fn beside(program: &Path, ending: &str) -> PathBuf {
    let mut name = OsString::from(program.as_os_str());
    name.push(".");
    name.push(ending);
    name.into()
}

/// Puts `new` where `program` is. Windows doesn't let a running program be written
/// over, but lets it be renamed: it stays as `.old` until the next start. When the
/// new file can't take its place, the old one goes back.
fn replace(program: &Path, new: &Path) -> std::io::Result<()> {
    let old = beside(program, "old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(program, &old)?;
    if let Err(error) = std::fs::rename(new, program) {
        std::fs::rename(&old, program)?;
        return Err(error);
    }
    Ok(())
}

/// Downloads the program beside this one, checks it and puts it in its place.
async fn install(
    asset: Asset,
    program: PathBuf,
    cancel: Arc<AtomicBool>,
    progress: tokio::sync::mpsc::UnboundedSender<UpdateMessage>,
) -> Result<(), String> {
    let new = beside(&program, "new");
    let result = download(&asset, &new, &cancel, &progress).await;
    let result = result.and_then(|()| replace(&program, &new).map_err(|e| e.to_string()));
    match result {
        Ok(()) => *RESTART.lock() = Some(program),
        Err(_) => {
            let _ = std::fs::remove_file(&new);
        }
    }
    result
}

async fn download(
    asset: &Asset,
    to: &Path,
    cancel: &AtomicBool,
    progress: &tokio::sync::mpsc::UnboundedSender<UpdateMessage>,
) -> Result<(), String> {
    use std::io::Write;
    let cannot_write =
        |e: std::io::Error| fill("the app’s folder can’t be written to ({0})", &[&e]);
    // First, so that a folder that can't be written to is said at once.
    let mut file = std::fs::File::create(to).map_err(cannot_write)?;
    let response = client()?
        .get(&asset.url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.to_string())?;
    let mut body = response.bytes_stream();
    let mut hash = Sha256::new();
    let (mut got, mut shown) = (0u64, 0u8);
    while let Some(chunk) = body.next().await {
        if cancel.load(Ordering::Relaxed) {
            return Err(String::new());
        }
        let chunk = chunk.map_err(|e| e.to_string())?;
        got += chunk.len() as u64;
        if got > asset.size {
            break;
        }
        hash.update(&chunk);
        file.write_all(&chunk).map_err(cannot_write)?;
        let percent = (got * 100 / asset.size.max(1)) as u8;
        if percent != shown {
            shown = percent;
            let _ = progress.send(UpdateMessage::Progress(percent));
        }
    }
    file.sync_all().map_err(cannot_write)?;
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != asset.size || digest != asset.sha256 {
        return Err(tr("the downloaded file is damaged").to_string());
    }
    // A cancel that arrived with the last piece still counts.
    if cancel.load(Ordering::Relaxed) {
        return Err(String::new());
    }
    Ok(())
}

fn installing(asset: Asset, program: PathBuf, cancel: Arc<AtomicBool>) -> Task<Message> {
    // Nothing starts until the task runs on the runtime.
    let messages = futures_util::stream::once(async move {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let result = install(asset, program, cancel, sender.clone()).await;
            let _ = sender.send(UpdateMessage::Downloaded(result));
        });
        futures_util::stream::unfold(receiver, |mut receiver| async move {
            let message = receiver.recv().await?;
            Some((Message::Update(message), receiver))
        })
    });
    Task::stream(messages.flatten())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether the user put this version off, and the time isn't over.
fn postponed(folder: &Path, version: &str, now: u64) -> bool {
    std::fs::read(folder.join(FILE))
        .ok()
        .and_then(|body| serde_json::from_slice::<Postponed>(&body).ok())
        // A clock moved back doesn't silence the question for good.
        .is_some_and(|p| p.version == version && now < p.until && p.until - now <= LATER.as_secs())
}

fn postpone(folder: &Path, version: &str, now: u64) -> std::io::Result<()> {
    let until = now + LATER.as_secs();
    let version = version.to_string();
    let body = serde_json::to_vec(&Postponed { version, until })?;
    std::fs::write(folder.join(FILE), body)
}

/// Removes what the last update left beside the program.
pub fn clean_up() {
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    for ending in ["old", "new"] {
        let _ = std::fs::remove_file(beside(&program, ending));
    }
}

/// The new program to start, once this one has closed everything.
pub fn take_restart() -> Option<PathBuf> {
    RESTART.lock().take()
}

impl App {
    /// Asks again in a window that has been open for hours.
    pub(crate) fn update_due(&self) -> bool {
        self.updater.checked.is_some_and(|at| at.elapsed() >= EVERY)
            && !matches!(
                self.updater.status,
                Status::Checking | Status::Downloading(..) | Status::Ready
            )
    }

    pub(crate) fn update_updater(&mut self, message: UpdateMessage) -> Task<Message> {
        match message {
            UpdateMessage::Check { asked } => {
                if matches!(
                    self.updater.status,
                    Status::Checking | Status::Downloading(..) | Status::Ready
                ) {
                    return Task::none();
                }
                self.updater.checked = Some(Instant::now());
                self.updater.status = Status::Checking;
                return Task::perform(check(), move |result| {
                    Message::Update(UpdateMessage::Checked { asked, result })
                });
            }
            UpdateMessage::Checked { asked, result } => match result {
                Ok(Some(release)) => {
                    let folder = &self.services.paths.data_dir;
                    self.updater.asking = asked || !postponed(folder, &release.version, now());
                    self.updater.status = Status::Available(release);
                }
                Ok(None) => self.updater.status = Status::Latest,
                Err(error) => {
                    tracing::info!(%error, "updates not checked");
                    self.updater.status = Status::Failed(if asked {
                        fill("Can’t check for updates: {0}", &[&error])
                    } else {
                        String::new()
                    });
                }
            },
            UpdateMessage::Later => {
                self.updater.asking = false;
                if let Status::Available(release) = &self.updater.status {
                    let folder = &self.services.paths.data_dir;
                    if let Err(error) = postpone(folder, &release.version, now()) {
                        tracing::warn!(%error, "the reminder can't be saved");
                    }
                }
            }
            UpdateMessage::Install => {
                let Status::Available(release) = self.updater.status.clone() else {
                    return Task::none();
                };
                let program = std::env::current_exe();
                let Some(asset) = release.asset.clone() else {
                    self.updater.asking = false;
                    return self
                        .open_link(release.download_url.as_deref().unwrap_or(&release.page));
                };
                let Ok(program) = program else {
                    self.updater.asking = false;
                    return self.open_link(&release.page);
                };
                self.updater.asking = true;
                self.updater.cancel = Arc::default();
                self.updater.status = Status::Downloading(release, 0);
                return installing(asset, program, self.updater.cancel.clone());
            }
            UpdateMessage::Cancel => {
                self.updater.cancel.store(true, Ordering::Relaxed);
                self.updater.asking = false;
            }
            UpdateMessage::Progress(percent) => {
                if let Status::Downloading(_, shown) = &mut self.updater.status {
                    *shown = percent;
                }
            }
            UpdateMessage::Downloaded(result) => {
                let Status::Downloading(release, _) = self.updater.status.clone() else {
                    return Task::none();
                };
                self.updater.asking = false;
                match result {
                    Ok(()) => self.updater.status = Status::Ready,
                    // Stopped by the user: the release is still there.
                    Err(error) if error.is_empty() => {
                        self.updater.status = Status::Available(release);
                    }
                    Err(error) => {
                        tracing::warn!(%error, "update not installed");
                        self.error = Some(fill("Update not installed: {0}", &[&error]));
                        self.updater.status = Status::Available(release);
                    }
                }
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_later_version_is_newer() {
        assert!(newer("v0.1.5", "0.1.4"));
        assert!(newer("v0.2.0", "0.1.9"));
        assert!(newer("0.10.0", "0.9.0"));
        assert!(!newer("v0.1.4", "0.1.4"));
        assert!(!newer("v0.1.3", "0.1.4"));
        assert!(!newer("nightly", "0.1.4"));
    }

    fn release(tag: &str, digest: &str) -> Vec<u8> {
        format!(
            r#"{{"tag_name":"{tag}","html_url":"https://github.com/o/r/releases/tag/{tag}",
            "assets":[{{"name":"apple-music-rust-windows-x64.exe","size":3,
            "browser_download_url":"https://github.com/o/r/x.exe","digest":{digest}}}]}}"#
        )
        .into_bytes()
    }

    #[test]
    fn a_release_is_read() {
        let windows = asset_name("windows", "x86_64");
        let body = release("v0.2.0", r#""sha256:ABCD""#);
        let found = read_release(&body, "0.1.4", windows).unwrap().unwrap();
        assert_eq!(found.version, "0.2.0");
        assert_eq!(found.asset.unwrap().sha256, "abcd");

        // Without a digest the executable can still be downloaded by browser.
        let body = release("v0.2.0", "null");
        let found = read_release(&body, "0.1.4", windows).unwrap().unwrap();
        assert!(!found.installs_itself());
        let found = read_release(&body, "0.1.4", None).unwrap().unwrap();
        assert!(!found.installs_itself());

        // Nothing newer, or no program for this computer yet.
        assert_eq!(read_release(&body, "0.2.0", windows).unwrap(), None);
        let arm = asset_name("windows", "aarch64");
        assert_eq!(read_release(&body, "0.1.4", arm).unwrap(), None);
    }

    #[test]
    fn later_lasts_a_day_for_that_version() {
        let folder = tempfile::tempdir().unwrap();
        postpone(folder.path(), "0.2.0", 1_000).unwrap();
        assert!(postponed(folder.path(), "0.2.0", 2_000));
        assert!(!postponed(folder.path(), "0.3.0", 2_000));
        assert!(!postponed(folder.path(), "0.2.0", 1_000 + LATER.as_secs()));
        assert!(!postponed(folder.path(), "0.2.0", 0));
    }

    #[test]
    fn the_program_is_replaced_or_left_as_it_was() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("app.exe");
        std::fs::write(&program, "one").unwrap();

        // A new file that isn't there leaves the old program in place.
        assert!(replace(&program, &beside(&program, "new")).is_err());
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "one");

        std::fs::write(beside(&program, "new"), "two").unwrap();
        replace(&program, &beside(&program, "new")).unwrap();
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "two");
        assert_eq!(
            std::fs::read_to_string(beside(&program, "old")).unwrap(),
            "one"
        );
    }
}
