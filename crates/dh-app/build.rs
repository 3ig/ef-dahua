fn main() {
    slint_build::compile("ui/main.slint").expect("the window's description is valid");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let icon = "../../packaging/windows/icon.ico";
        println!("cargo:rerun-if-changed={icon}");
        // Shown by the taskbar and the file manager.
        let mut about = winresource::WindowsResource::new();
        about.set_icon(icon);
        about.set("ProductName", "ef-dahua");
        about.set("FileDescription", "ef-dahua");
        about.set("OriginalFilename", "ef-dahua.exe");
        about.compile_for("dh-app").expect("the icon is valid");
    }
}
