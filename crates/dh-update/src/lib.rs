//! Finds new versions of the app on GitHub and installs them.
//!
//! How that is done depends on how the app was installed: a Mac app is replaced
//! as a whole, because its signature covers all of it; an AppImage is one file;
//! on Windows the libraries beside the program change with it. On Android the
//! file is only downloaded here, because the system itself installs it.

#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use self_update::backends::github;
use self_update::update::{Release, ReleaseAsset};
use self_update::{Download, Extract, MoveAll};
use sha2::{Digest, Sha256};

/// Where releases are published.
pub const OWNER: &str = "3ig";
pub const REPOSITORY: &str = "ef-dahua";
/// The program's name in every release.
const PROGRAM: &str = "ef-dahua";
/// More than any release needs.
const LARGEST: u64 = 1 << 30;
/// Holds the files of the previous version, which Windows still uses.
const LEFTOVERS: &str = ".ef-dahua-old";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    SelfUpdate(self_update::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("too many requests to GitHub from this network; try again later")]
    Busy,
    #[error("move the app to the Applications folder, open it from there and try again")]
    Translocated,
    #[error("this account may not change the folder that holds the app")]
    NotWritable,
    #[error("the release has no file for this computer")]
    NoFile,
    #[error("the release does not say what its file should contain")]
    NoDigest,
    #[error("the downloaded file is damaged")]
    Damaged,
    #[error("this copy of the app cannot replace itself")]
    Unknown,
}

impl From<self_update::Error> for Error {
    fn from(e: self_update::Error) -> Self {
        use self_update::Error as E;
        match e {
            E::RateLimited { .. } => Self::Busy,
            E::AppTranslocated { .. } => Self::Translocated,
            E::InstallPathNotWritable { .. } => Self::NotWritable,
            e => Self::SelfUpdate(e),
        }
    }
}

/// How this copy of the app is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// A Mac app.
    Bundle(PathBuf),
    AppImage(PathBuf),
    /// A folder with the program and its libraries.
    Folder(PathBuf),
    /// An Android app. [`Updater::install`] puts the new one at this path, for the
    /// system to install.
    Package(PathBuf),
    /// Built from source or installed by a package manager. Only told about new
    /// versions.
    Otherwise,
}

impl Installed {
    /// Not for Android, where the app has to say where it may put files.
    pub fn find() -> Self {
        let Ok(program) = std::env::current_exe() else {
            return Self::Otherwise;
        };
        let name = |p: &Path| p.file_name().is_some_and(|n| n == PROGRAM);
        if cfg!(target_os = "macos") {
            let app = program.ancestors().nth(3).filter(|_| name(&program));
            let app = app.filter(|a| a.extension().is_some_and(|e| e == "app"));
            return app.map_or(Self::Otherwise, |a| Self::Bundle(a.to_owned()));
        }
        if cfg!(target_os = "linux") {
            let file = std::env::var_os("APPIMAGE").map(PathBuf::from);
            let file = file.filter(|f| f.is_file());
            return file.map_or(Self::Otherwise, Self::AppImage);
        }
        match program.parent() {
            Some(folder) if is_release_folder(folder) => Self::Folder(folder.to_owned()),
            _ => Self::Otherwise,
        }
    }

    /// Start the installed version. This process should end then.
    pub fn open(&self) -> std::io::Result<()> {
        use std::process::Command;
        let mut command = match self {
            Self::Bundle(app) => {
                let mut open = Command::new("open");
                open.arg("-n").arg(app);
                open
            }
            Self::AppImage(file) => Command::new(file),
            Self::Folder(folder) => Command::new(folder.join(format!("{PROGRAM}.exe"))),
            Self::Package(_) | Self::Otherwise => return Ok(()),
        };
        command.spawn().map(drop)
    }
}

/// Only a folder made for a release: others may hold more than the app.
fn is_release_folder(folder: &Path) -> bool {
    folder.join(format!("{PROGRAM}.exe")).is_file() && folder.join("ef-dahua-release.txt").is_file()
}

/// A version newer than the running one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct New {
    pub version: String,
    /// Tells what has changed.
    pub page: String,
    /// Whether [`Updater::install`] can install it.
    pub installable: bool,
}

pub struct Updater {
    installed: Installed,
    version: String,
    target: String,
    /// Another server, for tests.
    server: Option<String>,
}

impl Updater {
    pub fn new(installed: Installed, version: &str) -> Self {
        Self {
            installed,
            version: version.into(),
            target: self_update::get_target().into(),
            server: None,
        }
    }

    /// Ask this server instead of GitHub.
    #[doc(hidden)]
    pub fn for_test(mut self, server: &str) -> Self {
        self.server = Some(server.into());
        self
    }

    /// Look for files of this platform, not of the one that this was built for.
    #[doc(hidden)]
    pub fn for_target(mut self, target: &str) -> Self {
        self.target = target.into();
        self
    }

    fn configure(&self) -> github::UpdateBuilder {
        let name = self.file_name();
        let mut update = github::Update::configure();
        update
            .repo_owner(OWNER)
            .repo_name(REPOSITORY)
            .bin_name(PROGRAM)
            .target(&self.target)
            .current_version(&self.version)
            .asset_matcher(move |assets| assets.iter().find(|a| a.name().ends_with(&name)).cloned())
            .max_download_size(LARGEST)
            .unattended();
        if let Some(server) = &self.server {
            update.api_base_url(server);
        }
        update
    }

    /// How the name of this platform's file ends in every release.
    fn file_name(&self) -> String {
        if let Installed::Package(_) = self.installed {
            return "-android.apk".into(); // one for all processors
        }
        let windows = self.target.contains("windows");
        let kind = if windows { "zip" } else { "tar.gz" };
        format!("-{}.{kind}", self.target)
    }

    fn file(&self, release: &Release) -> Option<ReleaseAsset> {
        let name = self.file_name();
        let mut assets = release.assets().iter();
        assets.find(|a| a.name().ends_with(&name)).cloned()
    }

    fn newer(&self) -> Result<Option<Release>, Error> {
        let mut update = self.configure();
        update.timeout(Duration::from_secs(20));
        match update.build()?.is_update_available() {
            // Nothing has been released yet.
            Err(self_update::Error::NotFound { .. }) => Ok(None),
            found => Ok(found?),
        }
    }

    /// Ask GitHub whether there is a newer version. Blocks.
    pub fn check(&self) -> Result<Option<New>, Error> {
        Ok(self.newer()?.map(|r| {
            let pages = format!("https://github.com/{OWNER}/{REPOSITORY}/releases");
            let page = r.release_notes_url().filter(|p| p.starts_with(&pages));
            New {
                version: r.version().trim_start_matches('v').into(),
                page: page.map_or(pages.clone(), str::to_owned),
                installable: self.installed != Installed::Otherwise && self.file(&r).is_some(),
            }
        }))
    }

    /// Download the newest version, check it, and put it in the place of this
    /// one. Blocks. `progress` gets parts from 0 to 1. The running program goes
    /// on until it ends.
    pub fn install(&self, progress: impl Fn(f32) + Send + Sync + 'static) -> Result<(), Error> {
        let release = self.newer()?.ok_or(Error::NoFile)?;
        let file = self.file(&release).ok_or(Error::NoFile)?;
        // GitHub gives it for every file. Without it nothing would be checked.
        let digest = file.digest().and_then(|d| d.strip_prefix("sha256:"));
        let digest = digest.ok_or(Error::NoDigest)?;
        let progress = move |done: u64, all: Option<u64>| {
            if let Some(all) = all.filter(|a| *a > 0) {
                progress(done as f32 / all as f32);
            }
        };
        match &self.installed {
            Installed::Folder(folder) => return replace_folder(folder, &file, digest, progress),
            // It may be there already, if the user was not sure the first time.
            Installed::Package(package) if has_digest(package, digest)? => return Ok(()),
            Installed::Package(package) => return download(&file, digest, package, progress),
            _ => {}
        }
        let mut update = self.configure();
        // Exactly the version that was looked at.
        update
            .release_tag(format!("v{}", release.version().trim_start_matches('v')))
            .check_install_path_writable(true)
            .progress_callback(progress);
        match &self.installed {
            Installed::Bundle(app) => {
                update
                    .bundle_path_in_archive("ef-dahua.app")
                    .bundle_install_path(app)
                    .verify_binary(is_signed);
            }
            Installed::AppImage(file) => {
                update
                    .bin_path_in_archive("ef-dahua.AppImage")
                    .bin_install_path(file);
            }
            _ => return Err(Error::Unknown),
        }
        update.build()?.update()?;
        Ok(())
    }
}

/// Reject a Mac app that has been changed after it was signed.
fn is_signed(app: &Path) -> self_update::Result<()> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let mut check = std::process::Command::new("/usr/bin/codesign");
    let check = check.args(["--verify", "--deep", "--strict"]).arg(app);
    if check.output().is_ok_and(|o| o.status.success()) {
        Ok(())
    } else {
        let reason = "the signature of the new version is damaged";
        Err(self_update::Error::verification_rejected(reason))
    }
}

/// Download a file. It is kept only if it is the one that was published.
fn download(
    file: &ReleaseAsset,
    digest: &str,
    to: &Path,
    progress: impl Fn(u64, Option<u64>) + Send + Sync + 'static,
) -> Result<(), Error> {
    let mut download = Download::from_url(file.download_url());
    download
        .max_download_size(LARGEST)
        .progress_callback(progress);
    download.request_header("accept", "application/octet-stream");
    let done = download.download_to(File::create(to)?);
    if done.is_ok() && has_digest(to, digest)? {
        return Ok(());
    }
    let _ = fs::remove_file(to);
    done?;
    Err(Error::Damaged)
}

/// Replace the files of a release one by one. Windows can move a library that is
/// in use, but not delete it, so the old ones stay until [`clean_up`].
fn replace_folder(
    folder: &Path,
    file: &ReleaseAsset,
    digest: &str,
    progress: impl Fn(u64, Option<u64>) + Send + Sync + 'static,
) -> Result<(), Error> {
    clean_up(folder);
    let denied = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::PermissionDenied => Error::NotWritable,
        _ => Error::Io(e),
    };
    // Beside the old files, because moving works only within one disk.
    let leftovers = folder.join(LEFTOVERS);
    fs::create_dir_all(&leftovers).map_err(denied)?;
    let work = tempfile::tempdir_in(&leftovers).map_err(denied)?;
    let archive = work.path().join("release.zip");
    download(file, digest, &archive, progress)?;
    let new = work.path().join("new");
    Extract::from_source(&archive).extract_into(&new)?;
    let new = new.join(PROGRAM);
    if !is_release_folder(&new) {
        return Err(Error::Damaged);
    }
    let old = leftovers.join("old");
    fs::create_dir_all(&old)?;
    let mut moves = MoveAll::from_temp(&old);
    for entry in fs::read_dir(&new)? {
        let entry = entry?;
        moves.add(entry.path(), folder.join(entry.file_name()));
    }
    moves.commit()?;
    Ok(())
}

fn has_digest(file: &Path, digest: &str) -> std::io::Result<bool> {
    Ok(file.is_file() && sha256(file)?.eq_ignore_ascii_case(digest))
}

fn sha256(file: &Path) -> std::io::Result<String> {
    let (mut file, mut hash) = (File::open(file)?, Sha256::new());
    let mut buffer = vec![0; 1 << 16];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            n => hash.update(&buffer[..n]),
        }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Delete what an earlier update has left in the folder of the program.
pub fn clean_up(folder: &Path) {
    let _ = fs::remove_dir_all(folder.join(LEFTOVERS));
}

impl Updater {
    /// To be called when the app starts.
    pub fn clean_up(&self) {
        match &self.installed {
            Installed::Folder(folder) => clean_up(folder),
            Installed::Package(package) => drop(fs::remove_file(package)),
            _ => {}
        }
    }
}
