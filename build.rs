fn main() {
    println!("cargo:rerun-if-changed=assets/app_icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    {
        let icon_path = std::path::Path::new("assets/app_icon.ico");
        if icon_path.exists() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/app_icon.ico");
            res.set("ProductName", "SM64CoopDX Mod Manager");
            res.set("FileDescription", "SM64CoopDX Mod Manager & Launcher");
            res.set("OriginalFilename", "sm64modmanager.exe");
            res.set("InternalName", "sm64modmanager");
            if let Err(err) = res.compile() {
                println!("cargo:warning=winresource skipped: {err}");
            }
        }
    }
}
