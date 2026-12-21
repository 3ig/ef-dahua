//! Shows what the app would say about new versions: `check 0.1.0`

fn main() -> Result<(), dh_update::Error> {
    let version = std::env::args().nth(1).unwrap_or_else(|| "0.0.0".into());
    let updater = dh_update::Updater::new(dh_update::Installed::find(), &version);
    println!("{:?}", updater.check()?);
    Ok(())
}
