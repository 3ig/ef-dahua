//! The user's device list, and device passwords in the system keychain.
//!
//! The list is a small JSON file without secrets.

#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

// Both have the same entries and errors.
#[cfg(target_os = "android")]
use keyring_core as keyring;

const SERVICE: &str = "ef-dahua";

static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Keep everything in this folder. For systems that give each app its own, such as
/// Android. Only the first call counts, and it must come before anything is read.
pub fn set_folder(folder: PathBuf) {
    let _ = FOLDER.set(folder);
}

/// The folder that was set with [`set_folder`].
pub fn own_folder() -> Option<PathBuf> {
    FOLDER.get().cloned()
}

fn data_folder() -> Option<PathBuf> {
    let usual = || directories::ProjectDirs::from("", "", "ef-dahua");
    let given = FOLDER.get().cloned();
    given.or_else(|| usual().map(|d| d.data_dir().to_owned()))
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("no folder for application data was found")]
    NoFolder,
    #[error("could not save the device list: {0}")]
    Io(#[from] io::Error),
    #[error("system keychain: {0}")]
    Keychain(#[from] keyring::Error),
}

/// How a device is reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Address {
    Serial(String),
    Host(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Never changes, so it also names the password.
    pub id: String,
    pub name: String,
    pub address: Address,
    /// Main service port, if not the usual one.
    #[serde(default)]
    pub port: Option<u16>,
    pub user: String,
    /// Watch live in the lower quality that needs less bandwidth.
    #[serde(default)]
    pub substream: bool,
    /// The cameras that move only with the older command, the first one in the
    /// lowest bit.
    #[serde(default)]
    pub older_moves: u32,
    /// How many cameras it had the last time, or 0 if it was never connected.
    #[serde(default)]
    pub cameras: u8,
}

impl Profile {
    pub fn new(name: String, address: Address, port: Option<u16>, user: String) -> Self {
        Self {
            id: format!("{:016x}", rand::random::<u64>()),
            name,
            address,
            port,
            user,
            substream: false,
            older_moves: 0,
            cameras: 0,
        }
    }
}

pub struct Store {
    file: PathBuf,
    profiles: Vec<Profile>,
}

impl Store {
    /// Open the list in the user's application data folder.
    ///
    /// The second value is where a damaged list was set aside, if it was.
    pub fn open() -> Result<(Self, Option<PathBuf>), StoreError> {
        Self::open_in(&data_folder().ok_or(StoreError::NoFolder)?)
    }

    pub fn open_in(folder: &Path) -> Result<(Self, Option<PathBuf>), StoreError> {
        fs::create_dir_all(folder)?;
        let file = folder.join("devices.json");
        let mut damaged = None;
        let profiles = match fs::read(&file) {
            Ok(data) => match serde_json::from_slice(&data) {
                Ok(p) => p,
                Err(_) => {
                    // Keep it: the user may be able to rescue its contents.
                    let mut n = 0;
                    let aside = loop {
                        let path = folder.join(format!("devices.damaged-{n}.json"));
                        if !path.exists() {
                            break path;
                        }
                        n += 1;
                    };
                    fs::rename(&file, &aside)?;
                    damaged = Some(aside);
                    Vec::new()
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok((Self { file, profiles }, damaged))
    }

    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    /// Add a device, or replace the one with the same id.
    pub fn save(&mut self, profile: Profile) -> Result<(), StoreError> {
        let mut list = self.profiles.clone();
        match list.iter_mut().find(|p| p.id == profile.id) {
            Some(p) => *p = profile,
            None => list.push(profile),
        }
        self.write(list)
    }

    /// Remove a device from the list. Its password is separate.
    pub fn remove(&mut self, id: &str) -> Result<(), StoreError> {
        let mut list = self.profiles.clone();
        list.retain(|p| p.id != id);
        self.write(list)
    }

    fn write(&mut self, list: Vec<Profile>) -> Result<(), StoreError> {
        let text = serde_json::to_vec_pretty(&list).map_err(io::Error::from)?;
        // Replace the file in one step, so a crash cannot leave half of it.
        let new = self.file.with_extension("json.new");
        fs::write(&new, text)?;
        fs::rename(&new, &self.file)?;
        self.profiles = list;
        Ok(())
    }
}

/// The user's choices about the app itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Look for new versions without being asked.
    pub check_for_updates: bool,
    /// Seconds since 1970.
    pub last_update_check: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            check_for_updates: true,
            last_update_check: 0,
        }
    }
}

impl Settings {
    fn file() -> Option<PathBuf> {
        Some(data_folder()?.join("settings.json"))
    }

    /// The defaults if there are none, or they cannot be read.
    pub fn load() -> Self {
        let text = Self::file().and_then(|f| fs::read(f).ok());
        text.and_then(|t| serde_json::from_slice(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), StoreError> {
        let file = Self::file().ok_or(StoreError::NoFolder)?;
        let new = file.with_extension("json.new");
        fs::write(
            &new,
            serde_json::to_vec_pretty(self).map_err(io::Error::from)?,
        )?;
        Ok(fs::rename(&new, &file)?)
    }
}

/// Passwords in the system keychain, by profile id.
///
/// The system may ask the user for permission, so these calls can block.
pub mod password {
    use super::{StoreError, SERVICE};
    #[cfg(not(target_os = "android"))]
    use keyring::{Entry, Error};
    #[cfg(target_os = "android")]
    use keyring_core::{Entry, Error};

    pub fn load(id: &str) -> Result<Option<String>, StoreError> {
        #[cfg(target_os = "macos")]
        return super::mac::load(id);
        #[cfg(not(target_os = "macos"))]
        read(id)
    }

    pub fn save(id: &str, password: &str) -> Result<(), StoreError> {
        #[cfg(target_os = "macos")]
        return super::mac::save(id, password);
        #[cfg(not(target_os = "macos"))]
        write(id, password)
    }

    pub fn forget(id: &str) -> Result<(), StoreError> {
        #[cfg(target_os = "macos")]
        return super::mac::forget(id);
        #[cfg(not(target_os = "macos"))]
        match Entry::new(SERVICE, id)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// To be called before the first use: Android's keystore has to be chosen.
    #[cfg(target_os = "android")]
    pub fn prepare() -> Result<(), StoreError> {
        keyring_core::set_default_store(android_native_keyring_store::Store::new()?);
        Ok(())
    }

    pub(super) fn read(id: &str) -> Result<Option<String>, StoreError> {
        match Entry::new(SERVICE, id)?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn write(id: &str, password: &str) -> Result<(), StoreError> {
        Ok(Entry::new(SERVICE, id)?.set_password(password)?)
    }
}

/// macOS lets only the build that saved a password read it without asking. The app
/// has no certificate from Apple, so each new version counts as another app. After
/// the user has allowed it once, the new version saves the password again as its own.
#[cfg(target_os = "macos")]
mod mac {
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use security_framework::base::Error;
    use security_framework::item::{ItemClass, ItemSearchOptions, Reference, SearchResult};
    use security_framework::os::macos::keychain::SecKeychain;

    use super::password::{read, write};
    use super::{StoreError, SERVICE};

    const NOT_FOUND: i32 = -25300;

    /// Whether the system may ask the user is one switch for the whole process.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn lock() -> MutexGuard<'static, ()> {
        ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn failed(e: Error) -> StoreError {
        keyring::Error::PlatformFailure(Box::new(e)).into()
    }

    /// Do something without letting the system ask the user.
    fn quietly<T>(work: impl FnOnce() -> Result<T, StoreError>) -> Result<T, StoreError> {
        let _quiet = SecKeychain::disable_user_interaction().map_err(failed)?;
        work()
    }

    pub fn load(id: &str) -> Result<Option<String>, StoreError> {
        let _guard = lock();
        if let Ok(found) = quietly(|| read(id)) {
            return Ok(found);
        }
        let found = read(id)?; // asks the user
        if let Some(password) = &found {
            // If this fails, the user is only asked again the next time.
            let _ = replace(id, password);
        }
        Ok(found)
    }

    pub fn save(id: &str, password: &str) -> Result<(), StoreError> {
        let _guard = lock();
        // Without asking first. That fails if the keychain is locked.
        replace(id, password).or_else(|_| write(id, password))
    }

    pub fn forget(id: &str) -> Result<(), StoreError> {
        let _guard = lock();
        delete(id)
    }

    fn replace(id: &str, password: &str) -> Result<(), StoreError> {
        quietly(|| {
            delete(id)?;
            write(id, password)
        })
    }

    /// Unlike the keyring crate, this does not read the password first, which could
    /// ask the user.
    fn delete(id: &str) -> Result<(), StoreError> {
        let found = ItemSearchOptions::new()
            .class(ItemClass::generic_password())
            .service(SERVICE)
            .account(id)
            .load_refs(true)
            .search();
        match found {
            Ok(items) => {
                for item in items {
                    if let SearchResult::Ref(Reference::KeychainItem(item)) = item {
                        item.delete();
                    }
                }
                Ok(())
            }
            Err(e) if e.code() == NOT_FOUND => Ok(()),
            Err(e) => Err(failed(e)),
        }
    }
}

/// Where to put saved pictures.
pub fn pictures_folder() -> std::path::PathBuf {
    if let Some(folder) = FOLDER.get() {
        return folder.join("saved"); // until the system takes them over
    }
    let user = directories::UserDirs::new();
    let folder = user.map(|u| u.picture_dir().unwrap_or(u.home_dir()).to_owned());
    folder.unwrap_or_default().join("ef-dahua")
}

/// Where to put saved videos unless the user chooses another folder.
pub fn videos_folder() -> std::path::PathBuf {
    if let Some(folder) = FOLDER.get() {
        return folder.join("saved");
    }
    let user = directories::UserDirs::new();
    let folder = user.map(|u| u.video_dir().unwrap_or(u.home_dir()).to_owned());
    folder.unwrap_or_default().join("ef-dahua")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);
    impl Folder {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("ef-dahua-test-{:x}", rand::random::<u64>())))
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn profile(name: &str) -> Profile {
        Profile::new(
            name.into(),
            Address::Serial("SN1".into()),
            None,
            "admin".into(),
        )
    }

    #[test]
    fn list_survives_reopening() {
        let dir = Folder::new();
        let (mut s, damaged) = Store::open_in(&dir.0).unwrap();
        assert!(damaged.is_none() && s.profiles().is_empty());
        let (mut a, b) = (profile("a"), profile("b"));
        s.save(a.clone()).unwrap();
        s.save(b.clone()).unwrap();
        a.name = "renamed".into();
        a.substream = true;
        s.save(a.clone()).unwrap();
        let (mut s, _) = Store::open_in(&dir.0).unwrap();
        assert_eq!(s.profiles(), [a.clone(), b.clone()]);
        s.remove(&a.id).unwrap();
        assert_eq!(Store::open_in(&dir.0).unwrap().0.profiles(), [b]);
    }

    #[test]
    fn damaged_list_is_kept_aside() {
        let dir = Folder::new();
        fs::create_dir_all(&dir.0).unwrap();
        for _ in 0..2 {
            fs::write(dir.0.join("devices.json"), "{oops").unwrap();
            let (s, damaged) = Store::open_in(&dir.0).unwrap();
            assert!(s.profiles().is_empty());
            assert_eq!(fs::read_to_string(damaged.unwrap()).unwrap(), "{oops");
        }
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    }
}
