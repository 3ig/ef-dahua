//! Starts the app on Android. Empty on other systems.

#![cfg(target_os = "android")]

mod activity;

use dh_app::Start;
use slint::android::android_activity::{MainEvent, PollEvent};

#[no_mangle]
fn android_main(app: slint::android::AndroidApp) {
    if let Some(folder) = app.internal_data_path() {
        dh_store::set_folder(folder);
        // Files that never got to the gallery, because the app has ended before.
        let _ = std::fs::remove_dir_all(dh_store::pictures_folder());
    }
    if let Err(e) = dh_store::password::prepare() {
        // The app then says so whenever it needs a password.
        eprintln!("the keystore is not available: {e}");
    }
    dh_app::system::set_android(activity::Activity::new(&app).expect("Java is there"));
    let listener = |event: &PollEvent| match event {
        PollEvent::Main(MainEvent::Start) => dh_app::set_away(false),
        PollEvent::Main(MainEvent::Stop) => dh_app::set_away(true),
        _ => {}
    };
    if let Err(e) = slint::android::init_with_event_listener(app, listener) {
        panic!("the window could not be prepared: {e}");
    }
    #[allow(unused_mut)]
    let mut start = Start::default();
    // Set by MainActivity, in debug builds only.
    #[cfg(debug_assertions)]
    {
        let port = std::env::var("SIMULATOR_PORT").ok();
        let password = std::env::var("SIMULATOR_PASSWORD").unwrap_or_default();
        start.update_server = std::env::var("UPDATE_SERVER").ok();
        start.simulator = port.and_then(|p| Some((p.parse().ok()?, password)));
    }
    if let Err(e) = dh_app::run(start) {
        panic!("{e}");
    }
    // Android may keep the process, but the window cannot be prepared twice in it.
    std::process::exit(0);
}
