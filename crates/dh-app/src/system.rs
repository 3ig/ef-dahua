//! What the app asks of the system it runs on.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::sync::OnceLock;

/// What only Android's own code can do. Called from any thread.
pub trait Android: Send + Sync {
    /// Show a web page, or something that was saved.
    fn open(&self, what: &str);
    /// Move a file to the gallery. Returns what to open to show it, if possible.
    fn publish(&self, file: &Path) -> Result<Option<String>, String>;
    /// Whether the screen stays on without being touched.
    fn keep_awake(&self, on: bool);
    /// Hide the bars of the system, or show them again.
    fn hide_bars(&self, on: bool);
    fn is_television(&self) -> bool;
    /// The name of the hardware decoder for a kind of video, if there is one.
    fn decoder(&self, kind: &str) -> Option<String>;
    /// Install a new version of the app. Waits for the user, who may refuse. When it is
    /// done, Android ends the app.
    fn install(&self, file: &Path) -> Result<(), String>;
    /// Put the app away, as the Home button does.
    fn put_away(&self);
}

static ANDROID: OnceLock<Box<dyn Android>> = OnceLock::new();

/// To be called first, and only on Android.
pub fn set_android(android: impl Android + 'static) {
    let _ = ANDROID.set(Box::new(android));
}

pub fn android() -> Option<&'static dyn Android> {
    ANDROID.get().map(|a| &**a)
}

/// Open a folder or a web page with the program that the system has for it.
pub fn open(what: &OsStr) {
    if let Some(android) = android() {
        return android.open(&what.to_string_lossy());
    }
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program).arg(what).status();
}

/// Bring a saved file to where the user finds it. Returns what to open to show it.
pub fn publish(file: &Path) -> Result<Option<OsString>, String> {
    match android() {
        Some(android) => Ok(android.publish(file)?.map(OsString::from)),
        None => Ok(file.parent().map(|f| f.as_os_str().to_owned())),
    }
}
