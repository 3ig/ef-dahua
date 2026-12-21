//! Uses the real system keychain, so it runs only on request:
//! `cargo test -p dh-store -- --ignored`

use dh_store::password;

#[test]
#[ignore = "uses the system keychain"]
fn password_round_trip() {
    let id = format!("test-{}", std::process::id());
    assert_eq!(password::load(&id).unwrap(), None);
    password::save(&id, "made-up").unwrap();
    let loaded = password::load(&id);
    password::forget(&id).unwrap();
    assert_eq!(loaded.unwrap().as_deref(), Some("made-up"));
    assert_eq!(password::load(&id).unwrap(), None);
    password::forget(&id).unwrap(); // nothing to forget is fine
}
