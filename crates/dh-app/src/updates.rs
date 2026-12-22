//! New versions of the app: when to look for them, and what the window shows.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use dh_store::Settings;
use dh_update::{Installed, New, Updater};

use crate::system::{android, open};
use crate::ui::{Dialog, UpdateState};
use crate::{on_ui, App};

/// Seconds between looking for new versions without being asked.
const INTERVAL: u64 = 24 * 60 * 60;

pub struct Updates {
    updater: Arc<Updater>,
    installed: Installed,
    settings: std::cell::RefCell<Settings>,
    found: std::cell::RefCell<Option<New>>,
    /// Start the new version after this one has ended.
    restart: std::cell::Cell<bool>,
}

impl Updates {
    pub fn new(server: Option<&str>) -> Self {
        let package = |folder: PathBuf| Installed::Package(folder.join("update.apk"));
        let installed = dh_store::own_folder().map_or_else(Installed::find, package);
        let mut updater = Updater::new(installed.clone(), env!("CARGO_PKG_VERSION"));
        if let Some(server) = server {
            updater = updater.for_test(server);
        }
        Self {
            updater: Arc::new(updater),
            installed,
            settings: Settings::load().into(),
            found: None.into(),
            restart: false.into(),
        }
    }

    /// To be called last.
    pub fn restart(&self) {
        if self.restart.get() {
            let _ = self.installed.open();
        }
    }
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

impl App {
    pub fn start_updates(&self) {
        let updater = self.updates.updater.clone();
        self.runtime.spawn_blocking(move || updater.clean_up());
        let settings = self.updates.settings.borrow().clone();
        self.window.set_version(env!("CARGO_PKG_VERSION").into());
        self.window
            .set_check_for_updates(settings.check_for_updates);
        let due = now().abs_diff(settings.last_update_check) >= INTERVAL;
        // While developing, there is no reason to ask.
        if settings.check_for_updates && due && !cfg!(debug_assertions) {
            self.look_for_update(false);
        }
    }

    fn change_settings(&self, change: impl FnOnce(&mut Settings)) {
        let mut settings = self.updates.settings.borrow_mut();
        change(&mut settings);
        if let Err(e) = settings.save() {
            let text = format!("Your choice was not saved. {e}");
            self.window.set_warning(text.into());
        }
    }

    pub fn check_for_updates(&self, on: bool) {
        self.window.set_check_for_updates(on);
        self.change_settings(|s| s.check_for_updates = on);
    }

    /// Problems are shown only if the user has asked.
    pub fn look_for_update(&self, asked: bool) {
        use UpdateState as S;
        let state = self.window.get_update_state();
        if matches!(state, S::Checking | S::Installing | S::Ready) {
            return;
        }
        if asked {
            self.window.set_update_state(S::Checking);
        }
        let updater = self.updates.updater.clone();
        self.runtime.spawn_blocking(move || {
            let found = updater.check();
            on_ui(move |app| {
                app.change_settings(|s| s.last_update_check = now());
                let w = &app.window;
                match found {
                    Ok(Some(new)) => {
                        w.set_new_version(new.version.as_str().into());
                        w.set_update_installable(new.installable);
                        w.set_update_state(S::Available);
                        app.updates.found.replace(Some(new));
                    }
                    Ok(None) if asked => w.set_update_state(S::Latest),
                    Err(e) if asked => {
                        w.set_update_note(format!("Could not look for a new version: {e}").into());
                        w.set_update_state(S::Failed);
                    }
                    Ok(None) | Err(_) => {}
                }
            });
        });
    }

    pub fn install_update(&self) {
        if self.window.get_update_state() == UpdateState::Installing {
            return;
        }
        self.window.set_update_part(0.0);
        self.window.set_update_state(UpdateState::Installing);
        let updater = self.updates.updater.clone();
        let installed = self.updates.installed.clone();
        self.runtime.spawn_blocking(move || {
            let shown = std::sync::atomic::AtomicU32::new(0);
            let done = updater.install(move |part| {
                let percent = (part * 100.0) as u32;
                let before = shown.swap(percent, std::sync::atomic::Ordering::Relaxed);
                if percent != before {
                    on_ui(move |app| app.window.set_update_part(part));
                }
            });
            let done = done.map_err(|e| e.to_string());
            let done = done.and_then(|()| match (&installed, android()) {
                (Installed::Package(file), Some(android)) => {
                    // Still running afterwards, so the user has refused.
                    android.install(file).map(|()| UpdateState::Available)
                }
                _ => Ok(UpdateState::Ready),
            });
            on_ui(move |app| match done {
                Ok(state) => app.window.set_update_state(state),
                Err(e) => {
                    let text = format!("The new version was not installed: {e}");
                    app.window.set_update_note(text.into());
                    app.window.set_update_state(UpdateState::Failed);
                }
            });
        });
    }

    /// Show what has changed, in the browser.
    pub fn open_release(&self) {
        if let Some(new) = &*self.updates.found.borrow() {
            let page = new.page.clone();
            self.runtime.spawn_blocking(move || open(page.as_ref()));
        }
    }

    pub fn restart(&self) {
        self.window.set_dialog(Dialog::None);
        if self.saving.get() {
            self.window
                .set_warning("Restart when the clip has been saved.".into());
            return;
        }
        self.updates.restart.set(true);
        let _ = slint::quit_event_loop();
    }
}
