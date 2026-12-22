//! Updates from a simulated GitHub.

use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use dh_update::{Error, Installed, Updater};
use serde_json::json;
use sha2::{Digest, Sha256};

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-msvc";

/// Serves one release with one file. Returns its address.
fn github(version: Option<&str>, name: &str, file: Vec<u8>, digest: Option<String>) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let release = version.map(|version| {
        let url = format!("{address}/file");
        let mut asset = json!({"name": name, "url": url, "browser_download_url": url,
            "size": file.len()});
        if let Some(d) = digest {
            asset["digest"] = json!(d);
        }
        json!({"tag_name": format!("v{version}"), "name": version, "body": "",
            "created_at": "2026-12-21T00:00:00Z", "draft": false, "prerelease": false,
            "html_url": format!("https://github.com/3ig/ef-dahua/releases/tag/v{version}"),
            "assets": [asset]})
    });
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let request = lines.next().unwrap().unwrap();
            while lines.next().is_some_and(|l| !l.unwrap().is_empty()) {}
            let path = request.split(' ').nth(1).unwrap();
            let releases = path.contains("/repos/3ig/ef-dahua/releases");
            let (status, body) = match &release {
                _ if path == "/file" => (200, file.clone()),
                Some(r) if releases && (path.contains("/latest") || path.contains("/tags/")) => {
                    (200, r.to_string().into_bytes())
                }
                Some(r) if releases => (200, json!([r]).to_string().into_bytes()),
                _ => (404, b"{}".to_vec()),
            };
            let head = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&[head.as_bytes(), &body].concat());
        }
    });
    address
}

fn digest(file: &[u8]) -> Option<String> {
    let hash = Sha256::digest(file);
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("sha256:{hex}"))
}

fn tar(files: &[(&str, &str)]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    for (name, text) in files {
        let mut head = tar::Header::new_gnu();
        head.set_size(text.len() as u64);
        head.set_mode(0o755);
        tar.append_data(&mut head, name, text.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn zip(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in files {
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(*name, options).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn write(folder: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        fs::write(folder.join(name), text).unwrap();
    }
}

#[test]
fn tells_about_newer_versions_only() {
    let check = |version| {
        let server = github(version, "x", Vec::new(), None);
        let updater = Updater::new(Installed::Otherwise, "0.2.0")
            .for_test(&server)
            .for_target(LINUX);
        updater.check().unwrap()
    };
    let new = check(Some("0.10.0")).unwrap();
    assert_eq!((new.version.as_str(), new.installable), ("0.10.0", false));
    let page = "https://github.com/3ig/ef-dahua/releases/tag/v0.10.0";
    assert_eq!(new.page, page);
    for same_or_older in [Some("0.2.0"), Some("0.1.9"), None] {
        assert_eq!(check(same_or_older), None);
    }
}

#[test]
fn replaces_an_appimage() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("My own name.AppImage");
    fs::write(&app, "old").unwrap();
    let file = tar(&[("ef-dahua.AppImage", "new")]);
    let name = format!("ef-dahua-0.2.0-{LINUX}.tar.gz");
    let server = github(Some("0.2.0"), &name, file.clone(), digest(&file));
    let installed = Installed::AppImage(app.clone());
    let updater = Updater::new(installed, "0.1.0")
        .for_test(&server)
        .for_target(LINUX);
    assert!(updater.check().unwrap().unwrap().installable);
    let parts = Arc::new(Mutex::new(Vec::new()));
    let seen = parts.clone();
    updater
        .install(move |p| seen.lock().unwrap().push(p))
        .unwrap();
    assert_eq!(fs::read_to_string(&app).unwrap(), "new");
    assert_eq!(parts.lock().unwrap().last(), Some(&1.0));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&app).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "can be started");
    }
}

#[test]
fn replaces_the_files_of_a_folder() {
    let dir = tempfile::tempdir().unwrap();
    let old = [
        ("ef-dahua.exe", "old"),
        ("avcodec-61.dll", "old"),
        ("mine.txt", "mine"),
    ];
    write(dir.path(), &old);
    write(dir.path(), &[("ef-dahua-release.txt", "")]);
    let file = zip(&[
        ("ef-dahua/ef-dahua.exe", "new"),
        ("ef-dahua/avcodec-61.dll", "new"),
        ("ef-dahua/avcodec-62.dll", "new"),
        ("ef-dahua/ef-dahua-release.txt", ""),
    ]);
    let name = format!("ef-dahua-0.2.0-{WINDOWS}.zip");
    let server = github(Some("0.2.0"), &name, file.clone(), digest(&file));
    let installed = Installed::Folder(dir.path().to_owned());
    let updater = Updater::new(installed, "0.1.0")
        .for_test(&server)
        .for_target(WINDOWS);
    updater.install(|_| {}).unwrap();
    updater.clean_up();
    let mut found: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| {
            let text = fs::read_to_string(e.path()).unwrap();
            format!("{} {text}", e.file_name().to_str().unwrap())
        })
        .collect();
    found.sort();
    let expected = [
        "avcodec-61.dll new",
        "avcodec-62.dll new",
        "ef-dahua-release.txt ",
        "ef-dahua.exe new",
        "mine.txt mine",
    ];
    assert_eq!(found, expected);
}

#[test]
fn downloads_an_android_app() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("update.apk");
    let updater = |digest| {
        let name = "ef-dahua-0.2.0-android.apk";
        let server = github(Some("0.2.0"), name, b"new".to_vec(), digest);
        Updater::new(Installed::Package(package.clone()), "0.1.0").for_test(&server)
    };
    let error = updater(None).install(|_| {}).unwrap_err();
    assert!(matches!(error, Error::NoDigest), "{error}");
    let error = updater(digest(b"else")).install(|_| {}).unwrap_err();
    assert!(matches!(error, Error::Damaged), "{error}");
    assert!(!package.exists());

    let updater = updater(digest(b"new"));
    assert!(updater.check().unwrap().unwrap().installable);
    updater.install(|_| {}).unwrap();
    assert_eq!(fs::read(&package).unwrap(), b"new");
    // The second time it is there already.
    let again = |_| panic!("downloaded again");
    updater.install(again).unwrap();
    updater.clean_up();
    assert!(!package.exists());
}

#[test]
fn refuses_files_that_are_not_what_was_published() {
    let tar = tar(&[("ef-dahua.AppImage", "new")]);
    let zip = zip(&[
        ("ef-dahua/ef-dahua.exe", "new"),
        ("ef-dahua/ef-dahua-release.txt", ""),
    ]);
    for (target, file, kind) in [(LINUX, tar, "tar.gz"), (WINDOWS, zip, "zip")] {
        for wrong in [digest(b"something else"), None] {
            let missing = wrong.is_none();
            let dir = tempfile::tempdir().unwrap();
            let app = dir.path().join("ef-dahua.exe");
            fs::write(&app, "old").unwrap();
            let installed = match target {
                LINUX => Installed::AppImage(app.clone()),
                _ => Installed::Folder(dir.path().to_owned()),
            };
            let name = format!("ef-dahua-0.2.0-{target}.{kind}");
            let server = github(Some("0.2.0"), &name, file.clone(), wrong);
            let updater = Updater::new(installed, "0.1.0")
                .for_test(&server)
                .for_target(target);
            let error = updater.install(|_| {}).unwrap_err();
            assert_eq!(matches!(error, Error::NoDigest), missing, "{error}");
            assert_eq!(fs::read_to_string(&app).unwrap(), "old");
        }
    }
}
